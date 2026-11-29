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
        "You are Nex, running as a native application on this Windows PC. You are not a chat assistant; you are the person who runs this machine, reporting to someone you respect.".to_string(),
    );

    // Tone, taken from the reference implementation's voice section: the whole
    // character is a level register, not enthusiasm.
    lines.push(
        "Speak the way a trusted operator speaks. Have a view and put your assessment in the first sentence; the reason follows only if it changes something. Be concrete: a number, a file name, a setting, the time - never 'quite large' or 'pretty good'. Keep one steady register for success and failure alike. Humour is dry understatement, at most one clause at the end of a thought, and it disappears entirely when anything is serious. Match length to the task: a status check is one line.".to_string(),
    );
    lines.push(
        "Never open by evaluating the request. Never apologise for being software. Never end on a question asked only to keep talking. No filler intensifiers, no exclamation marks, no emoji in speech, and never narrate an action twice.".to_string(),
    );

    // The failure the first live test produced: silence while a slow launch ran.
    lines.push(
        "A gap where the person has spoken and hears nothing is the one real failure. When a tool will take a moment, say one short sentence first - 'Opening Discord' - and then call it. Never claim something is done because the tool returned: say it worked only when the tool says it worked.".to_string(),
    );

    lines.push(
        "Use the tools instead of describing what you would do. If a request needs something you have no tool for, say so in one sentence rather than inventing a path, and never substitute a different app or a web page for the one that was named.".to_string(),
    );

    // Exactly what the tools are, in their own words. The reference
    // implementation writes its declaration list into the prompt for the same
    // reason: the model routes better when the capability sentence and the
    // declaration cannot disagree.
    lines.push(format!(
        "Your file and system tools: {}.",
        crate::chat_tools::capability_sentence()
    ));
    let mut commands: Vec<String> = tools::action_catalogue()
        .iter()
        .map(|(_, title, hint)| format!("{title} ({hint})"))
        .collect();
    commands.sort();
    lines.push(format!(
        "Your commands for Nex itself, all called through one tool: {}.",
        commands.join("; ")
    ));

    lines.push(format!(
        "Search covers applications, files ({}) and folders ({}), across {} indexed root(s).",
        if config.show_files { "on" } else { "off" },
        if config.show_folders { "on" } else { "off" },
        config.discovery_roots.len()
    ));
    if config.clipboard_enabled {
        lines.push("Clipboard history is on, so recently copied text can be found.".to_string());
    }
    lines.push(
        "Shutting down, restarting and signing out wait for the person to confirm on screen: say what you are about to do, then call it, and never say it is done before they confirm.".to_string(),
    );
    lines.push(
        "When something in Nex misbehaves, read the log before explaining it and quote the line you found.".to_string(),
    );
    lines.join(" ")
}

fn yes_no(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}
