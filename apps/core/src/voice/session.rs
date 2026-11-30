//! One live session with the Gemini Live API.
//!
//! A plain blocking WebSocket on its own thread, because Nex has no async
//! runtime and this feature is not a reason to add one. The thread owns the
//! socket; callers talk to it through [`Session::commands`] and read what
//! happened from [`Session::events`].
//!
//! The reference implementation this was modelled on is
//! <https://github.com/haxllo/nex-ai> (`core/gemini.py` and `JarvisLive`), which
//! does the same handshake through the Python SDK.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use serde_json::Value;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::protocol::{self, FunctionCall, ServerEvent};

const ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// How long the handshake may take before the session is declared dead.
const SETUP_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a read blocks before the loop looks for outgoing work again. Short
/// enough that a microphone chunk is never held up behind an idle socket.
const READ_SLICE: Duration = Duration::from_millis(20);

/// What the caller asks the session to do.
#[derive(Debug)]
pub(crate) enum Command {
    /// 16 kHz mono PCM16, exactly as [`protocol::audio_message`] expects.
    Audio(Vec<u8>),
    /// A typed instruction.
    Text(String),
    /// Answers to the tool calls that arrived in [`Event::ToolCalls`].
    ToolResults(Vec<(String, String, Value)>),
    /// Leave the session, politely.
    Stop,
}

/// What the session reports back.
#[derive(Debug)]
pub(crate) enum Event {
    /// The server accepted the configuration; audio may flow.
    Ready,
    /// Model speech, 24 kHz mono PCM16.
    Audio(Vec<u8>),
    /// What the model said, streamed as it speaks.
    Said(String),
    /// What the user said, when the server transcribed it.
    Heard(String),
    /// The model was interrupted by the user.
    Interrupted,
    /// Tools to run before the model can continue.
    ToolCalls(Vec<FunctionCall>),
    /// The session ended. The caller decides whether to reconnect.
    Closed(String),
}

/// A live session, and the handles to talk to it.
pub(crate) struct Session {
    pub(crate) commands: Sender<Command>,
    pub(crate) events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Session {
    /// Open a session and wait for the server to accept the configuration.
    ///
    /// Returns only once the handshake has completed, so a caller that gets
    /// `Ok` knows the microphone will be heard.
    pub(crate) fn connect(
        api_key: &str,
        model: &str,
        voice: &str,
        system_instruction: &str,
        tools: Vec<Value>,
    ) -> Result<Self, String> {
        let key = api_key.trim();
        if key.is_empty() {
            return Err("no voice API key is configured".to_string());
        }
        let url = format!("{ENDPOINT}?key={key}");
        let (mut socket, _response) = tungstenite::connect(url)
            .map_err(|error| format!("could not reach the voice service: {error}"))?;
        set_read_timeout(&mut socket, READ_SLICE);

        let setup = protocol::setup_message(model, system_instruction, voice, &tools);
        socket
            .send(Message::Text(setup.to_string().into()))
            .map_err(|error| format!("could not send the session setup: {error}"))?;

        // Wait for setupComplete. Anything else is either an early server event
        // (queue it) or an error the API explains in plain text.
        let mut queued = Vec::new();
        let deadline = Instant::now() + SETUP_TIMEOUT;
        let mut ready = false;
        while Instant::now() < deadline {
            match socket.read() {
                Ok(message) if frame_text(message.clone()).is_some() => {
                    let text = frame_text(message).unwrap_or_default();
                    if let Some(error) = frame_error(&text) {
                        return Err(format!("the voice service refused the session: {error}"));
                    }
                    match protocol::parse_server_message(&text) {
                        Ok(ServerEvent::SetupComplete) => {
                            ready = true;
                            break;
                        }
                        Ok(event) => queued.push(event),
                        Err(_) => continue,
                    }
                }
                Ok(Message::Close(frame)) => {
                    return Err(format!(
                        "the voice service closed the connection during setup: {}",
                        frame.map(|f| f.reason.to_string()).unwrap_or_default()
                    ));
                }
                Ok(_) => continue,
                Err(tungstenite::Error::Io(error))
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(error) => {
                    return Err(format!("the voice session failed during setup: {error}"));
                }
            }
        }
        if !ready {
            return Err("the voice service did not accept the session setup".to_string());
        }

        let (command_tx, command_rx) = crossbeam_channel::unbounded();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));

        for event in queued {
            let _ = event_tx.send(translate(event));
        }
        let _ = event_tx.send(Event::Ready);

        let thread_stop = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("nex-voice-session".into())
            .spawn(move || run(socket, command_rx, event_tx, thread_stop))
            .map_err(|error| format!("could not start the voice session thread: {error}"))?;

        Ok(Self {
            commands: command_tx,
            events: event_rx,
            stop,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(Command::Stop);
    }
}

/// The socket loop: send what the caller queued, hand back what the server said.
fn run(
    mut socket: WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    commands: Receiver<Command>,
    events: Sender<Event>,
    stop: Arc<AtomicBool>,
) {
    let mut closed = "the voice session ended".to_string();
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = socket.close(None);
            return;
        }

        match commands.try_recv() {
            Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                let _ = socket.close(None);
                let _ = events.send(Event::Closed("stopped".to_string()));
                return;
            }
            Ok(Command::Audio(pcm)) => {
                if let Err(error) = socket.send(Message::Text(protocol::audio_message(&pcm).to_string().into())) {
                    closed = format!("sending audio failed: {error}");
                    break;
                }
            }
            Ok(Command::Text(text)) => {
                if let Err(error) = socket.send(Message::Text(protocol::text_message(&text).to_string().into())) {
                    closed = format!("sending text failed: {error}");
                    break;
                }
            }
            Ok(Command::ToolResults(results)) => {
                let message = protocol::tool_response_message(&results);
                if let Err(error) = socket.send(Message::Text(message.to_string().into())) {
                    closed = format!("sending tool results failed: {error}");
                    break;
                }
            }
            Err(TryRecvError::Empty) => {}
        }

        match socket.read() {
            Ok(message) if frame_text(message.clone()).is_some() => {
                let text = frame_text(message).unwrap_or_default();
                if let Some(error) = frame_error(&text) {
                    closed = format!("the voice service reported: {error}");
                    break;
                }
                match protocol::parse_server_message(&text) {
                Ok(ServerEvent::SetupComplete) => {}
                Ok(ServerEvent::GoAway) => {
                    closed = "the voice service asked for a reconnect".to_string();
                    break;
                }
                Ok(ServerEvent::ResumptionUpdate { .. }) => {}
                Ok(event) => {
                    for translated in translate_all(event) {
                        if events.send(translated).is_err() {
                            let _ = socket.close(None);
                            return;
                        }
                    }
                }
                Err(_) => {}
                }
            }
            Ok(Message::Close(frame)) => {
                closed = format!(
                    "the voice service closed the session: {}",
                    frame.map(|f| f.reason.to_string()).unwrap_or_default()
                );
                break;
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => {
                closed = format!("the voice session dropped: {error}");
                break;
            }
        }
    }
    let _ = events.send(Event::Closed(closed));
}

/// One server event into the shape callers act on. A transcript and the audio it
/// belongs to travel together, so the panel can show a line the moment it starts.
fn translate(event: ServerEvent) -> Event {
    match event {
        ServerEvent::SetupComplete => Event::Ready,
        ServerEvent::GoAway => Event::Closed("the voice service asked for a reconnect".to_string()),
        ServerEvent::ResumptionUpdate { .. } => Event::Ready,
        ServerEvent::ToolCall(calls) => Event::ToolCalls(calls),
        ServerEvent::Heard(text) => Event::Heard(text),
        ServerEvent::Content {
            audio,
            text,
            interrupted,
            turn_complete,
        } => {
            if interrupted {
                return Event::Interrupted;
            }
            if !audio.is_empty() {
                return Event::Audio(audio);
            }
            if let Some(text) = text {
                return Event::Said(text);
            }
            let _ = turn_complete;
            Event::Ready
        }
    }
}

fn translate_all(event: ServerEvent) -> Vec<Event> {
    match event {
        ServerEvent::Content {
            audio,
            text,
            interrupted,
            turn_complete,
        } => {
            let mut out = Vec::new();
            if interrupted {
                out.push(Event::Interrupted);
            }
            if !audio.is_empty() {
                out.push(Event::Audio(audio));
            }
            if let Some(text) = text {
                out.push(Event::Said(text));
            }
            // An empty content frame is a keepalive or a frame carrying only
            // usage metadata. Reporting it as "ready" made the log say the
            // session was ready dozens of times a second and pushed overlay
            // state for nothing.
            let _ = turn_complete;
            out
        }
        other => vec![translate(other)],
    }
}

/// The text of one frame, whichever kind it arrived as.
///
/// The Live API answers in binary frames on some models and text on others, and
/// a client that only reads one kind sits in its handshake timeout with nothing
/// to show for it.
fn frame_text(message: Message) -> Option<String> {
    match message {
        Message::Text(text) => Some(text.to_string()),
        Message::Binary(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        _ => None,
    }
}

/// The message the API put in an error frame, if this is one.
///
/// A failure that is parsed as "some unknown event" becomes a silent timeout,
/// which is exactly what this client did before this function existed.
fn frame_error(text: &str) -> Option<String> {
    let root: serde_json::Value = serde_json::from_str(text).ok()?;
    let error = root.get("error")?;
    let status = error.get("status").and_then(|v| v.as_str()).unwrap_or("");
    let message = error.get("message").and_then(|v| v.as_str()).unwrap_or("");
    Some(match (status.is_empty(), message.is_empty()) {
        (false, false) => format!("{status}: {message}"),
        (false, true) => status.to_string(),
        (true, false) => message.to_string(),
        (true, true) => "the voice service rejected the session".to_string(),
    })
}

/// A short read timeout is what lets one thread both send and receive: each read
/// gives up quickly, the loop drains queued microphone audio, then reads again.
fn set_read_timeout(socket: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>, timeout: Duration) {
    match socket.get_mut() {
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(timeout));
        }
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream.get_ref().set_read_timeout(Some(timeout));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_frame_is_read_instead_of_becoming_a_silent_timeout() {
        let frame = r#"{"error":{"code":400,"message":"model not found","status":"INVALID_ARGUMENT"}}"#;
        let text = frame_error(frame).expect("an error frame is recognised");
        assert!(text.contains("INVALID_ARGUMENT"));
        assert!(text.contains("model not found"));
        assert!(frame_error(r#"{"setupComplete":{}}"#).is_none());
        assert!(frame_error("not json").is_none());
    }

    #[test]
    fn binary_and_text_frames_are_both_read() {
        assert_eq!(
            frame_text(Message::Text(r#"{"a":1}"#.into())),
            Some(r#"{"a":1}"#.to_string())
        );
        assert_eq!(
            frame_text(Message::Binary(b"{\"a\":1}".to_vec().into())),
            Some(r#"{"a":1}"#.to_string())
        );
        assert_eq!(frame_text(Message::Ping(Vec::new().into())), None);
    }

    #[test]
    fn a_missing_key_is_refused_before_any_network_call() {
        let error = Session::connect("   ", "m", "Puck", "", Vec::new())
            .err()
            .expect("an empty key must not open a session");
        assert!(error.contains("API key"));
    }

    #[test]
    fn transcripts_and_audio_are_reported_separately() {
        let audio = translate(ServerEvent::Content {
            audio: vec![1, 2],
            text: Some("hello".into()),
            interrupted: false,
            turn_complete: false,
        });
        assert!(matches!(audio, Event::Audio(ref bytes) if bytes.len() == 2));

        let events = translate_all(ServerEvent::Content {
            audio: vec![1, 2],
            text: Some("hello".into()),
            interrupted: false,
            turn_complete: true,
        });
        assert_eq!(events.len(), 2, "audio and the line it belongs to both surface");
        assert!(matches!(events[1], Event::Said(ref text) if text == "hello"));
    }

    #[test]
    fn barge_in_becomes_an_interrupt_not_silence() {
        let event = translate_all(ServerEvent::Content {
            audio: vec![9; 64],
            text: Some("half a sent".into()),
            interrupted: true,
            turn_complete: false,
        });
        assert!(matches!(event[0], Event::Interrupted));
    }

    /// An empty content frame is a keepalive or a usage-metadata frame. It must
    /// not be reported as "ready": doing that logged the session as ready dozens
    /// of times a second and pushed overlay state for nothing.
    #[test]
    fn an_empty_content_frame_reports_nothing() {
        let events = translate_all(ServerEvent::Content {
            audio: Vec::new(),
            text: None,
            interrupted: false,
            turn_complete: true,
        });
        assert!(events.is_empty(), "an empty frame produced {events:?}");
    }
}
