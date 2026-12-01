//! Wire format for the Gemini Live API.
//!
//! Every frame is JSON text matching `BidiGenerateContentClientMessage` (us to
//! the server) or `BidiGenerateContentServerMessage` (the server to us). The
//! reference lives at <https://ai.google.dev/api/live>; the shapes here were
//! written against it, and the tests below pin them so a refactor cannot quietly
//! rename a field and turn a working session into a silent one.
//!
//! Outbound messages are built as `serde_json::Value` rather than a big enum
//! with `Option` fields on purpose: the protocol requires exactly one top-level
//! field per message, and a hand-built object makes that obvious at the call
//! site instead of hiding it behind a serializer.

use base64::Engine;
use serde_json::{Value, json};

/// Microphone audio is sent as 16-bit mono PCM at 16 kHz.
pub(crate) const INPUT_SAMPLE_RATE: u32 = 16_000;

/// Gemini answers with 16-bit mono PCM at 24 kHz.
pub(crate) const OUTPUT_SAMPLE_RATE: u32 = 24_000;

pub(crate) const INPUT_MIME: &str = "audio/pcm;rate=16000";

/// A function the model asked us to run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FunctionCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

/// What the server said on one frame.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ServerEvent {
    /// The session configuration was accepted; audio may flow from here.
    SetupComplete,
    /// Model speech and/or its transcript.
    Content {
        /// Decoded 16-bit mono PCM at [`OUTPUT_SAMPLE_RATE`].
        audio: Vec<u8>,
        /// What the model said, when transcription is enabled.
        text: Option<String>,
        /// The model was cut off by the user speaking.
        interrupted: bool,
        /// The model finished this turn.
        turn_complete: bool,
    },
    /// Tool invocations to run and answer.
    ToolCall(Vec<FunctionCall>),
    /// The server is about to drop the connection; the client should reconnect.
    GoAway,
    /// What the user said, when input transcription is on.
    Heard(String),
    /// Whether the session can be resumed after a drop.
    ResumptionUpdate { resumable: bool },
}

/// Build the first frame: model, modality, instructions and the tool list.
pub(crate) fn setup_message(
    model: &str,
    system_instruction: &str,
    voice: &str,
    tools: &[Value],
) -> Value {
    let mut generation_config = json!({ "responseModalities": ["AUDIO"] });
    if !voice.trim().is_empty() {
        generation_config["speechConfig"] = json!({
            "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } }
        });
    }
    let mut setup = json!({
        "model": if model.starts_with("models/") {
            model.to_string()
        } else {
            format!("models/{model}")
        },
        "generationConfig": generation_config,
        "systemInstruction": { "parts": [{ "text": system_instruction }] },
        // Both transcriptions, so the panel can show what was heard and said.
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
    });
    if !tools.is_empty() {
        setup["tools"] = json!([{ "functionDeclarations": tools }]);
    }
    json!({ "setup": setup })
}

/// One microphone chunk, already 16 kHz mono PCM16.
pub(crate) fn audio_message(pcm: &[u8]) -> Value {
    json!({
        "realtimeInput": {
            "audio": {
                "mimeType": INPUT_MIME,
                "data": base64::engine::general_purpose::STANDARD.encode(pcm),
            }
        }
    })
}

/// A typed instruction, for the text box and for tray commands that should not
/// wait for a spoken one.
pub(crate) fn text_message(text: &str) -> Value {
    json!({
        "clientContent": {
            "turns": [{ "role": "user", "parts": [{ "text": text }] }],
            "turnComplete": true,
        }
    })
}

/// Answers to [`ServerEvent::ToolCall`], in the order they were asked.
pub(crate) fn tool_response_message(results: &[(String, String, Value)]) -> Value {
    let function_responses: Vec<Value> = results
        .iter()
        .map(|(id, name, response)| {
            json!({ "id": id, "name": name, "response": { "output": response } })
        })
        .collect();
    json!({ "toolResponse": { "functionResponses": function_responses } })
}

/// Parse one server frame. Unknown fields and unknown message kinds are ignored
/// rather than treated as errors: the API adds both over time, and a session
/// should survive meeting a new one.
pub(crate) fn parse_server_message(text: &str) -> Result<ServerEvent, serde_json::Error> {
    let root: Value = serde_json::from_str(text)?;

    if root.get("setupComplete").is_some() {
        return Ok(ServerEvent::SetupComplete);
    }
    if root.get("goAway").is_some() {
        return Ok(ServerEvent::GoAway);
    }
    if let Some(update) = root.get("sessionResumptionUpdate") {
        return Ok(ServerEvent::ResumptionUpdate {
            resumable: update.get("resumable").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    if let Some(call) = root.get("toolCall") {
        let calls = call
            .get("functionCalls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|call| {
                        Some(FunctionCall {
                            id: call.get("id").and_then(Value::as_str)?.to_string(),
                            name: call.get("name").and_then(Value::as_str)?.to_string(),
                            args: call.get("args").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Ok(ServerEvent::ToolCall(calls));
    }
    if let Some(content) = root.get("serverContent") {
        let mut audio = Vec::new();
        let mut text = None;
        if let Some(parts) = content
            .get("modelTurn")
            .and_then(|turn| turn.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(data) = part
                    .get("inlineData")
                    .and_then(|blob| blob.get("data"))
                    .and_then(Value::as_str)
                {
                    if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(data) {
                        audio.extend_from_slice(&decoded);
                    }
                }
                if let Some(chunk) = part.get("text").and_then(Value::as_str) {
                    if !chunk.is_empty() {
                        text.get_or_insert_with(String::new).push_str(chunk);
                    }
                }
            }
        }
        // What the user said, when input transcription is on. Dropping this
        // left no way to tell "it misheard" from "it never heard".
        if let Some(heard) = content
            .get("inputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
        {
            if !heard.is_empty() {
                return Ok(ServerEvent::Heard(heard.to_string()));
            }
        }
        // With transcription on, the transcript arrives beside the audio rather
        // than in the turn.
        if text.is_none() {
            if let Some(chunk) = content
                .get("outputTranscription")
                .and_then(|t| t.get("text"))
                .and_then(Value::as_str)
            {
                if !chunk.is_empty() {
                    text = Some(chunk.to_string());
                }
            }
        }
        return Ok(ServerEvent::Content {
            audio,
            text,
            interrupted: content.get("interrupted").and_then(Value::as_bool).unwrap_or(false),
            turn_complete: content
                .get("turnComplete")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    // A frame carrying only inputTranscription, usageMetadata, voiceActivity or
    // anything else newer than this file: nothing to act on.
    Ok(ServerEvent::Content {
        audio: Vec::new(),
        text: None,
        interrupted: false,
        turn_complete: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_names_the_model_and_asks_for_audio() {
        let message = setup_message("gemini-3.8-live", "You are Nex.", "Puck", &[]);
        assert_eq!(message["setup"]["model"], "models/gemini-3.8-live");
        assert_eq!(message["setup"]["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(
            message["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]
                ["prebuiltVoiceConfig"]["voiceName"],
            "Puck"
        );
        assert_eq!(message["setup"]["systemInstruction"]["parts"][0]["text"], "You are Nex.");
        // No tools means no tools key at all, not an empty list the API may reject.
        assert!(message["setup"].get("tools").is_none());
    }

    #[test]
    fn a_model_that_already_carries_the_prefix_is_not_prefixed_twice() {
        let message = setup_message("models/gemini-live-2.5-flash-native-audio", "", "", &[]);
        assert_eq!(message["setup"]["model"], "models/gemini-live-2.5-flash-native-audio");
        assert!(message["setup"]["generationConfig"].get("speechConfig").is_none());
    }

    #[test]
    fn tools_travel_as_function_declarations() {
        let tool = json!({"name": "search", "description": "find files"});
        let message = setup_message("m", "", "", std::slice::from_ref(&tool));
        assert_eq!(message["setup"]["tools"][0]["functionDeclarations"][0]["name"], "search");
    }

    #[test]
    fn microphone_audio_is_base64_pcm16_at_16k() {
        let message = audio_message(&[1, 0, 2, 0]);
        assert_eq!(message["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
        // Little-endian PCM16 samples survive the round trip byte for byte.
        let encoded = message["realtimeInput"]["audio"]["data"].as_str().unwrap();
        let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        assert_eq!(decoded, vec![1, 0, 2, 0]);
    }

    #[test]
    fn tool_responses_answer_every_call_by_id() {
        let message = tool_response_message(&[
            ("call-1".into(), "search".into(), json!({"hits": 3})),
            ("call-2".into(), "open".into(), json!({"ok": true})),
        ]);
        let responses = message["toolResponse"]["functionResponses"].as_array().unwrap();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["id"], "call-1");
        assert_eq!(responses[0]["response"]["output"]["hits"], 3);
        assert_eq!(responses[1]["name"], "open");
    }

    #[test]
    fn setup_complete_is_recognised() {
        assert_eq!(parse_server_message(r#"{"setupComplete":{}}"#).unwrap(), ServerEvent::SetupComplete);
    }

    #[test]
    fn model_audio_and_transcript_are_decoded_together() {
        let frame = r#"{"serverContent":{"modelTurn":{"parts":[
            {"inlineData":{"mimeType":"audio/pcm;rate=24000","data":"AQACAAMA"}},
            {"text":"Opening "}]},
            "turnComplete":true}}"#;
        let event = parse_server_message(frame).unwrap();
        match event {
            ServerEvent::Content { audio, text, turn_complete, interrupted } => {
                assert_eq!(audio.len(), 6); // "AQACAAMA" is six bytes
                assert_eq!(text.as_deref(), Some("Opening "));
                assert!(turn_complete);
                assert!(!interrupted);
            }
            other => panic!("expected content, got {other:?}"),
        }
    }

    #[test]
    fn barge_in_reports_as_interrupted() {
        let frame = r#"{"serverContent":{"interrupted":true}}"#;
        match parse_server_message(frame).unwrap() {
            ServerEvent::Content { interrupted, audio, .. } => {
                assert!(interrupted);
                assert!(audio.is_empty());
            }
            other => panic!("expected content, got {other:?}"),
        }
    }

    #[test]
    fn a_lone_transcript_frame_is_read() {
        let frame = r#"{"serverContent":{"outputTranscription":{"text":"Done."}}}"#;
        match parse_server_message(frame).unwrap() {
            ServerEvent::Content { text, .. } => assert_eq!(text.as_deref(), Some("Done.")),
            other => panic!("expected content, got {other:?}"),
        }
    }

    #[test]
    fn tool_calls_arrive_with_their_ids_and_arguments() {
        let frame = r#"{"toolCall":{"functionCalls":[
            {"id":"a1","name":"search","args":{"query":"tax"}},
            {"id":"a2","name":"open","args":{}}]}}"#;
        match parse_server_message(frame).unwrap() {
            ServerEvent::ToolCall(calls) => {
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[0].id, "a1");
                assert_eq!(calls[0].args["query"], "tax");
                assert_eq!(calls[1].name, "open");
            }
            other => panic!("expected a tool call, got {other:?}"),
        }
    }

    #[test]
    fn unknown_frames_and_fields_do_not_stop_the_session() {
        // A frame with a message kind this file has never heard of, plus one with
        // a field added after it was written.
        assert!(parse_server_message(r#"{"someFutureEvent":{"x":1}}"#).is_ok());
        assert!(parse_server_message(r#"{"serverContent":{"brandNew":1,"turnComplete":true}}"#).is_ok());
        assert!(parse_server_message(r#"{"sessionResumptionUpdate":{"resumable":true}}"#).is_ok());
    }

    #[test]
    fn go_away_asks_for_a_reconnect() {
        assert_eq!(parse_server_message(r#"{"goAway":{"timeLeft":"10s"}}"#).unwrap(), ServerEvent::GoAway);
    }
}
