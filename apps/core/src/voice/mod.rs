//! Voice control: speak to Nex, and it does what the panel can do.
//!
//! The engine talks to the Gemini Live API directly over a WebSocket. It was
//! built after reading <https://github.com/haxllo/nex-ai>, a Python assistant
//! that does the same thing through the same API; what was taken from it is the
//! protocol knowledge and the discipline around irreversible actions, not its
//! runtime. There is no Python here, no second process, and the tools it may call
//! are the ones Nex already exposes to a click.
//!
//! Layout:
//! * [`protocol`] - the wire format, pinned by tests, no I/O.
//! * [`tools`] - what the model may do, composed from the chat tools and the
//!   panel's own action list rather than restated.
//! * [`session`] - the blocking WebSocket session: setup, duplex audio, tool calls.
//! * [`audio`] - capture at 16 kHz and playback at 24 kHz, resampled to whatever
//!   the device actually runs at, with barge-in that empties the speaker queue.
//! * [`dispatch`] - what one function call means: a chat tool, a panel command,
//!   the log, or a refusal.
//! * [`runtime`] - the one thread that owns a session: when to connect, when to
//!   listen, when the session has gone quiet long enough to close.
//! * `session` - the WebSocket session: setup, duplex audio, tool calls.
//! * `audio` - capture and playback, and the barge-in flag between them.
//!
//! Nothing in this module runs unless `voice_enabled` is set in the config.

pub(crate) mod audio;
pub(crate) mod check;
pub(crate) mod dispatch;
pub(crate) mod protocol;
pub(crate) mod runtime;
pub(crate) mod session;
pub(crate) mod tools;

#[cfg(test)]
mod tests {
    /// The sample rate the microphone is opened at has to match what the
    /// protocol announces to the server, or every word arrives at the wrong speed.
    #[test]
    fn announced_rates_match_the_audio_constants() {
        assert_eq!(super::protocol::INPUT_MIME, "audio/pcm;rate=16000");
        assert_eq!(super::protocol::INPUT_SAMPLE_RATE, 16_000);
        assert_eq!(super::protocol::OUTPUT_SAMPLE_RATE, 24_000);
    }
}

/// What the model is told about itself before a session starts.
///
/// Written from the live config rather than a fixed string, the same lesson the
/// reference implementation learned: a prompt that says "you can search" when
/// search is switched off teaches the model to promise what it cannot do. Limits
/// are stated as plainly as abilities.
pub(crate) fn instruction(config: &crate::config::Config) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(
        "You are Nex, a launcher for this Windows PC, and you speak rather than draw. Keep answers to one or two sentences: the person is looking at a keyboard, not a screen full of text."
            .to_string(),
    );
    lines.push(
        "Use the tools rather than describing what you would do. If a request needs something Nex has no tool for, say so in one sentence instead of inventing a path."
            .to_string(),
    );
    lines.push(format!(
        "Search modes available: applications {}, files {}, folders {}. The index covers {} root(s).",
        if config.search_mode_default == crate::config::SearchMode::Apps { "default" } else { "available" },
        yes_no(config.show_files),
        yes_no(config.show_folders),
        config.discovery_roots.len(),
    ));
    if config.clipboard_enabled {
        lines.push("Clipboard history is on, so recently copied text can be found.".to_string());
    }
    if config.uninstall_actions_enabled {
        lines.push("Uninstalling is offered by the panel; say so rather than running it yourself.".to_string());
    }
    lines.push(
        "Shutting down, restarting and signing out are confirmed by the person on screen. Say what you are about to do, then call the tool; never claim it is done before the confirmation."
            .to_string(),
    );
    lines.push(
        "When something in Nex misbehaves, read the log before explaining it, and quote the line you found."
            .to_string(),
    );
    lines.join(" ")
}

fn yes_no(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}
