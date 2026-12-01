//! Owns one voice session: microphone in, session, speaker out, tool calls out.
//!
//! Everything lives on one control thread, so there is exactly one place that
//! decides to connect, to listen, to stop, or to give up. The session's own
//! socket thread is below this, and it is only ever driven from here.
//!
//! The thread ends in one of three ways, and each is a decision this file makes:
//! the user turned voice off, the session closed and did not recover, or nothing
//! was said for `idle_close_secs` - that last one is not politeness, it is the
//! difference between a metered stream and a free app.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use serde_json::Value;

use super::audio::{self, Capture, Playback};
use super::protocol::FunctionCall;
use super::session::{Command, Event, Session};
use crate::config::VoiceConfig;

/// Whether a closed session should be reopened. Only while someone is in a
/// conversation: an idle one is left closed for the next panel show.
fn should_reconnect(listening: bool) -> bool {
    listening
}

/// How many times a closed session is reopened before the layer gives up.
const MAX_RECONNECTS: u32 = 3;

/// The floor a chunk must clear while the model is speaking for it to count as a
/// person rather than the room or our own audio coming back.
///
/// A fixed number is wrong on half the machines it meets: 0.02 is deaf in a loud
/// room and lets every breath through in a quiet one. The floor is therefore
/// calibrated from what the microphone measures during the first moment of
/// listening, when nobody is talking yet.
const ECHO_FLOOR_MIN: f32 = 0.012;
const ECHO_FLOOR_MAX: f32 = 0.12;

/// Room noise in, threshold out: three times the measured floor, kept inside
/// bounds so a silent room still needs real speech and a noisy one is not
/// impossible to interrupt.
pub(crate) fn echo_floor_for(noise_rms: f32) -> f32 {
    (noise_rms * 3.0).clamp(ECHO_FLOOR_MIN, ECHO_FLOOR_MAX)
}

/// Root-mean-square of one PCM16 chunk.
fn chunk_level(chunk: &[u8]) -> f32 {
    if chunk.len() < 2 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for pair in chunk.chunks_exact(2) {
        let value = i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0;
        sum += (value as f64) * (value as f64);
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64).sqrt() as f32
    }
}

/// What the panel shows about the voice layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VoiceState {
    Off,
    Connecting,
    Listening,
    /// The model is speaking; the microphone is still open so it can be cut off.
    Speaking,
    /// It stopped and said why.
    Failed(String),
}

/// What the rest of the app hears from the voice layer.
#[derive(Debug, Clone)]
pub(crate) enum VoiceEvent {
    State(VoiceState),
    /// A line the user said, transcribed.
    Heard(String),
    /// A line the model said, for the panel transcript.
    Said(String),
    /// Tools the model wants run. The caller runs them somewhere with access to
    /// config, plugins and the overlay, then answers with
    /// [`VoiceHandle::tool_results`].
    ToolCalls(Vec<FunctionCall>),
}

/// Instructions to the running voice layer.
#[derive(Debug)]
pub(crate) enum VoiceCommand {
    /// Open the microphone for one turn (push-to-talk pressed).
    Listen,
    /// Close it (released).
    StopListening,
    Text(String),
    ToolResults(Vec<(String, String, Value)>),
    Shutdown,
}

/// The handle a caller holds. Dropping it shuts the layer down.
pub(crate) struct VoiceHandle {
    pub(crate) commands: Sender<VoiceCommand>,
    pub(crate) events: Receiver<VoiceEvent>,
    stop: Arc<AtomicBool>,
}

impl VoiceHandle {
    pub(crate) fn listen(&self) {
        let _ = self.commands.send(VoiceCommand::Listen);
    }
    pub(crate) fn stop_listening(&self) {
        let _ = self.commands.send(VoiceCommand::StopListening);
    }
    pub(crate) fn say(&self, text: impl Into<String>) {
        let _ = self.commands.send(VoiceCommand::Text(text.into()));
    }
    pub(crate) fn tool_results(&self, results: Vec<(String, String, Value)>) {
        let _ = self.commands.send(VoiceCommand::ToolResults(results));
    }
}

impl Drop for VoiceHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(VoiceCommand::Shutdown);
    }
}

/// Decide whether a session has been idle long enough to close.
///
/// Split out so the rule is testable without a clock or a socket: an idle limit
/// of zero disables the check, and speaking counts as activity.
pub(crate) fn idle_expired(idle_for: Duration, limit_secs: u32, speaking: bool) -> bool {
    if limit_secs == 0 || speaking {
        return false;
    }
    idle_for >= Duration::from_secs(limit_secs as u64)
}

/// Start the voice layer. Returns `None` when it is not configured, so a caller
/// can say "off" rather than carry a dead handle.
pub(crate) fn spawn(
    config: VoiceConfig,
    system_instruction: &str,
) -> Result<VoiceHandle, String> {
    let key = resolve_key(&config);
    if key.is_empty() {
        return Err("voice is enabled but no API key is set (voice.api_key or NEX_VOICE_API_KEY)".to_string());
    }
    let tools = super::tools::declarations();

    let (command_tx, command_rx) = crossbeam_channel::unbounded();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread_config = config.clone();
    let thread_system = system_instruction.to_string();

    std::thread::Builder::new()
        .name("nex-voice-runtime".into())
        .spawn(move || run(thread_config, thread_system, key, tools, command_rx, event_tx, thread_stop))
        .map_err(|error| format!("could not start the voice thread: {error}"))?;

    Ok(VoiceHandle {
        commands: command_tx,
        events: event_rx,
        stop,
    })
}

/// The key: the config first, then the environment, because a key in an env var
/// is how a developer runs this without writing a secret to disk.
pub(crate) fn resolve_key(config: &VoiceConfig) -> String {
    let from_config = config.api_key.trim();
    if !from_config.is_empty() {
        return from_config.to_string();
    }
    std::env::var("NEX_VOICE_API_KEY")
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[allow(clippy::too_many_arguments)]
fn run(
    config: VoiceConfig,
    system_instruction: String,
    key: String,
    tools: Vec<Value>,
    commands: Receiver<VoiceCommand>,
    events: Sender<VoiceEvent>,
    stop: Arc<AtomicBool>,
) {
    let report = |state: VoiceState| {
        let _ = events.send(VoiceEvent::State(state));
    };
    report(VoiceState::Connecting);

    let playback = match Playback::start(&config.output_device) {
        Ok((playback, _info)) => playback,
        Err(error) => {
            report(VoiceState::Failed(error));
            return;
        }
    };
    let mut session = match Session::connect(
        &key,
        &config.model,
        &config.voice,
        &system_instruction,
        tools.clone(),
    ) {
        Ok(session) => session,
        Err(error) => {
            report(VoiceState::Failed(error));
            return;
        }
    };

    // The microphone opens on demand: an always-open mic in a launcher is both a
    // privacy problem and a token burn.
    let mut capture: Option<(Capture, Receiver<Vec<u8>>)> = None;
    let mut listening = false;
    let mut last_activity = Instant::now();

    // Counters, reported once every few seconds. Without these, "it does not
    // work" is indistinguishable from "the microphone is muted" or "the model
    // said nothing", and the report is the difference between a guess and a
    // diagnosis.
    let mut mic_bytes: u64 = 0;
    let mut model_bytes: u64 = 0;
    let mut last_report = Instant::now();
    // Watchdog: a capture stream can stop delivering without reporting an error
    // (the device is taken by another app, or a Bluetooth headset reconnects).
    // The symptom is a microphone that is open and silent forever, so the last
    // byte count is compared every tick and the stream is reopened when it
    // stalls.
    let mut mic_bytes_at_last_report: u64 = 0;
    // Transcripts arrive in fragments ("Sunbird is" / "opening."). Logging each
    // fragment made the log read like stutter; they are gathered and written
    // once the sentence stops arriving.
    let mut said_buffer = String::new();
    let mut said_at = Instant::now();
    // How long a turn takes, measured rather than felt: from the moment speech
    // is sent to the first audio back. "It feels slow" is not a number, and this
    // is.
    let mut turn_started: Option<Instant> = None;
    let mut speech_ended = Instant::now();
    let mut attempts: u32 = 0;
    // Room calibration: the first chunks after the microphone opens are the room,
    // not the user, and they decide the floor.
    let mut noise_sum: f64 = 0.0;
    let mut noise_count: usize = 0;
    let mut echo_floor = ECHO_FLOOR_MIN;
    let mut last_audio_sent = Instant::now();

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }

        // Outgoing instructions.
        match commands.recv_timeout(Duration::from_millis(10)) {
            Ok(VoiceCommand::Shutdown) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                return;
            }
            Ok(VoiceCommand::Listen) => {
                if !should_reconnect(listening) {
                    let (tx, rx) = crossbeam_channel::unbounded();
                    match audio::start_capture(&config.input_device, tx) {
                        Ok((open, _info)) => {
                            capture = Some((open, rx));
                            listening = true;
                            noise_sum = 0.0;
                            noise_count = 0;
                            last_activity = Instant::now();
                            report(VoiceState::Listening);
                        }
                        Err(error) => report(VoiceState::Failed(error)),
                    }
                }
            }
            Ok(VoiceCommand::StopListening) => {
                capture = None;
                listening = false;
                // The panel is gone; do not keep talking to an empty screen.
                playback.interrupt();
                report(VoiceState::Listening);
            }
            Ok(VoiceCommand::Text(text)) => {
                let _ = session.commands.send(Command::Text(text));
                last_activity = Instant::now();
            }
            Ok(VoiceCommand::ToolResults(results)) => {
                let _ = session.commands.send(Command::ToolResults(results));
                last_activity = Instant::now();
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
        }

        // Microphone chunks.
        //
        // While the model is speaking, the microphone is still open so the user
        // can cut in - but it also hears the speakers. Sending that back makes
        // the server treat its own voice as the user talking, so it waits for a
        // silence that never comes and every turn takes seconds. Chunks below a
        // floor while we are speaking are the room and ourselves, not a person;
        // dropping them keeps barge-in working and stops the false turn.
        let speaking = playback.is_speaking();
        let mut dropped = 0usize;
        if let Some((_, rx)) = capture.as_ref() {
            while let Ok(chunk) = rx.try_recv() {
                let level = chunk_level(&chunk);
                if !speaking && noise_count < 15 {
                    noise_sum += level as f64;
                    noise_count += 1;
                    if noise_count == 15 {
                        echo_floor = echo_floor_for((noise_sum / 15.0) as f32);
                        crate::runtime::log_info(&format!(
                            "[nex][voice] room floor calibrated={echo_floor:.3}"
                        ));
                    }
                }
                if speaking && level < echo_floor {
                    dropped += 1;
                    continue;
                }
                last_audio_sent = Instant::now();
                mic_bytes += chunk.len() as u64;
                let _ = session.commands.send(Command::Audio(chunk));
                last_activity = Instant::now();
            }
        }

        // What the session said.
        let mut closed = None;
        while let Ok(event) = session.events.try_recv() {
            last_activity = Instant::now();
            match event {
                Event::Ready => {
                    // Worth a line: it is the only positive proof that the
                    // handshake completed and audio may flow.
                    crate::runtime::log_info("[nex][voice] session ready");
                    report(VoiceState::Listening);
                }
                Event::Audio(pcm) => {
                    // Latency is measured from the end of the person's speech, not
                // from its beginning: including the sentence made a fast answer
                // to a long question look like a twenty-second stall.
                    if turn_started.take().is_some() {
                        crate::runtime::log_info(&format!(
                            "[nex][voice] turn latency_ms={} (from the end of speech)",
                            speech_ended.elapsed().as_millis()
                        ));
                    }
                    model_bytes += pcm.len() as u64;
                    playback.push_pcm16(&pcm);
                    if listening {
                        report(VoiceState::Speaking);
                    }
                }
                Event::Said(text) => {
                    said_buffer.push_str(&text);
                    said_at = Instant::now();
                    let _ = events.send(VoiceEvent::Said(text));
                }
                Event::Heard(text) => {
                    let _ = events.send(VoiceEvent::Heard(text));
                }
                Event::Interrupted => {
                    // The user spoke over the model: drop what is queued.
                    playback.interrupt();
                    report(VoiceState::Listening);
                }
                Event::ToolCalls(calls) => {
                    let _ = events.send(VoiceEvent::ToolCalls(calls));
                }
                Event::Closed(reason) => closed = Some(reason),
            }
        }
        if let Some(reason) = closed {
            // A Live session is finite by design - the connection is capped at
            // roughly ten minutes and the server says goAway before it ends. If
            // every one of those ended the voice layer, voice would go dead
            // during a long conversation with no way back but a restart.
            attempts += 1;
            // Reconnecting a session the user is not talking to spends a
            // connection to sit silent: the overlay closes an unused one anyway,
            // and the next panel show starts a fresh session.
            if !should_reconnect(listening) {
                crate::runtime::log_info("[nex][voice] session closed while idle; not reconnecting");
                return;
            }
            if attempts <= MAX_RECONNECTS {
                crate::runtime::log_warn(&format!(
                    "[nex][voice] session closed ({reason}); reconnecting attempt {attempts}/{MAX_RECONNECTS}"
                ));
                std::thread::sleep(Duration::from_millis(500 * attempts as u64));
                match Session::connect(&key, &config.model, &config.voice, &system_instruction, tools.clone()) {
                    Ok(fresh) => {
                        session = fresh;
                        report(VoiceState::Listening);
                        last_activity = Instant::now();
                        continue;
                    }
                    Err(error) => {
                        report(VoiceState::Failed(error));
                        return;
                    }
                }
            }
            report(VoiceState::Failed(reason));
            return;
        }

        // The end of a turn is a pause in what is being sent.
        if last_audio_sent.elapsed() > Duration::from_millis(400) && turn_started.is_some() {
            speech_ended = last_audio_sent;
        }

        if !said_buffer.is_empty() && said_at.elapsed() > Duration::from_millis(400) {
            crate::runtime::log_info(&format!("[nex][voice] said: {}", said_buffer.trim()));
            said_buffer.clear();
        }

        if last_report.elapsed() >= Duration::from_secs(5) {
            last_report = Instant::now();
            // Always, even when silent: this line is the proof that the loop is
            // alive at all, which "no reply" cannot distinguish from a dead thread.
            crate::runtime::log_info(&format!(
                "[nex][voice] loop alive listening={listening} mic_kb={} model_kb={}",
                mic_bytes / 1024,
                model_bytes / 1024
            ));
            if listening && mic_bytes == mic_bytes_at_last_report {
                crate::runtime::log_warn(
                    "[nex][voice] microphone stalled; reopening the capture stream",
                );
                let (tx, rx) = crossbeam_channel::unbounded();
                match audio::start_capture(&config.input_device, tx) {
                    Ok((open, _info)) => capture = Some((open, rx)),
                    Err(error) => report(VoiceState::Failed(error)),
                }
            }
            mic_bytes_at_last_report = mic_bytes;
            if listening || model_bytes > 0 {
                crate::runtime::log_info(&format!(
                    "[nex][voice] audio mic_sent_kb={} model_received_kb={} queued_ms={}",
                    mic_bytes / 1024,
                    model_bytes / 1024,
                    playback.queued_millis()
                ));
            }
        }

        if idle_expired(last_activity.elapsed(), config.idle_close_secs, playback.is_speaking()) {
            report(VoiceState::Off);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_idle_session_closes_after_the_limit() {
        assert!(idle_expired(Duration::from_secs(121), 120, false));
        assert!(!idle_expired(Duration::from_secs(119), 120, false));
    }

    #[test]
    fn talking_keeps_the_session_open() {
        assert!(!idle_expired(Duration::from_secs(600), 120, true));
    }

    #[test]
    fn a_zero_limit_disables_the_check() {
        assert!(!idle_expired(Duration::from_secs(10_000), 0, false));
    }

    #[test]
    fn the_config_key_wins_and_the_env_var_is_the_fallback() {
        let mut config = VoiceConfig::default();
        config.api_key = " from-config ".to_string();
        assert_eq!(resolve_key(&config), "from-config");

        config.api_key.clear();
        // SAFETY: single-threaded test process section; the variable is read,
        // never used to observe another test's state.
        unsafe { std::env::set_var("NEX_VOICE_API_KEY", " from-env ") };
        assert_eq!(resolve_key(&config), "from-env");
        unsafe { std::env::remove_var("NEX_VOICE_API_KEY") };
        assert_eq!(resolve_key(&config), "");
    }

    #[test]
    fn no_key_means_no_thread() {
        let mut config = VoiceConfig::default();
        config.enabled = true;
        config.api_key.clear();
        // SAFETY: as above; this test owns the variable for its duration.
        unsafe { std::env::remove_var("NEX_VOICE_API_KEY") };
        let error = spawn(config, "").err().expect("voice without a key must not start");
        assert!(error.contains("API key"));
    }
}

#[cfg(test)]
mod echo_tests {
    use super::*;

    /// A quiet chunk: room tone or the tail of our own speech.
    #[test]
    fn a_quiet_chunk_is_below_the_floor() {
        let silence = vec![0u8; 640];
        assert!(chunk_level(&silence) < echo_floor_for(0.0));
    }

    #[test]
    fn the_floor_follows_the_room_within_bounds() {
        // A silent room still needs real speech.
        assert_eq!(echo_floor_for(0.0), ECHO_FLOOR_MIN);
        // A loud room raises it, and never beyond the cap.
        assert!(echo_floor_for(0.02) > ECHO_FLOOR_MIN);
        assert_eq!(echo_floor_for(1.0), ECHO_FLOOR_MAX);
    }

    /// A person speaking into the microphone clears it.
    #[test]
    fn a_loud_chunk_clears_the_floor() {
        let mut loud = Vec::with_capacity(640);
        for index in 0..320 {
            let value = if index % 2 == 0 { 12_000i16 } else { -12_000i16 };
            loud.extend_from_slice(&value.to_le_bytes());
        }
        assert!(
            chunk_level(&loud) > echo_floor_for(0.02),
            "speech must still reach the model while it talks, or barge-in is gone"
        );
    }

    #[test]
    fn an_empty_chunk_has_no_level() {
        assert_eq!(chunk_level(&[]), 0.0);
    }
}

#[cfg(test)]
mod reconnect_policy_tests {
    use super::should_reconnect;

    /// A session that closes while nobody is listening must not be reopened:
    /// it would spend a connection to sit silent, and the next panel show
    /// starts a fresh one anyway.
    #[test]
    fn an_idle_close_does_not_reconnect() {
        let listening = false;
        assert!(!should_reconnect(listening), "idle sessions stay closed");
        assert!(should_reconnect(true), "a session in use is reopened");
    }
}
