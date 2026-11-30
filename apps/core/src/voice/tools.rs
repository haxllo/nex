//! What the voice model is allowed to do inside Nex.
//!
//! Nothing here re-implements a capability. Every tool resolves to a code path a
//! user already takes:
//!
//! * the chat tools (`open_path`, `search_paths`, `read_file`, …) execute through
//!   [`crate::chat_tools::run`], the same function the chat view calls, so a
//!   spoken command and a typed one cannot drift apart;
//! * the built-in actions are generated from
//!   [`crate::action_registry::built_in_actions`], which is the list the panel
//!   shows, so a new panel action becomes a spoken one without touching this file;
//! * `read_logs` reads the same log file the diagnostics bundle collects.
//!
//! Destructive and irreversible verbs are flagged by [`requires_confirmation`],
//! and the caller must route them through the existing confirmation prompt. The
//! model is never allowed to confirm its own action.

use serde_json::{Value, json};

/// Where a call actually goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// A tool from [`crate::chat_tools`], run through [`crate::chat_tools::run`].
    Chat(&'static str),
    /// A panel action, run through the same selection path a click takes.
    BuiltinAction(&'static str),
    /// The tail of `nex.log`, for "what went wrong?".
    ReadLogs,
    /// The panel's own index: apps, files, folders and actions.
    Search,
    /// Search and open an application by name, in one call.
    OpenApp,
    /// Search the web in the browser.
    WebSearch,
}

/// Tools bundled here rather than in `chat_tools`, because only voice needs them.
pub(crate) const READ_LOGS: &str = "read_logs";
pub(crate) const RUN_NEX_ACTION: &str = "run_nex_action";
pub(crate) const NEX_SEARCH: &str = "nex_search";
pub(crate) const OPEN_APP: &str = "open_app";
pub(crate) const SEARCH_WEB: &str = "search_web";

/// The declarations sent in the session setup message.
///
/// Gemini wants `{"type": "OBJECT"}`; the chat catalogue is JSON Schema in
/// lowercase. Rather than keep two copies, the chat declarations are converted.
pub(crate) fn declarations() -> Vec<Value> {
    let mut out = Vec::new();

    if let Some(entries) = crate::chat_tools::tool_declarations().as_array() {
        for entry in entries {
            let Some(function) = entry.get("function") else {
                continue;
            };
            let mut declaration = function.clone();
            if let Some(parameters) = declaration.get_mut("parameters") {
                uppercase_types(parameters);
            }
            out.push(declaration);
        }
    }

    let mut action_ids = Vec::new();
    let mut action_hints = Vec::new();
    for (id, title, hint) in action_catalogue() {
        action_ids.push(Value::String(id.to_string()));
        action_hints.push(format!("{title}: {hint}"));
    }
    if !action_ids.is_empty() {
        out.push(json!({
            "name": RUN_NEX_ACTION,
            "description": format!(
                "Run one of Nex's own commands, exactly as choosing it in the panel does. \
                 Use this for anything the app itself can do rather than for files: {}. \
                 Shutdown, restart and sign out are irreversible and are confirmed by the \
                 user on screen, so say what you are about to do before calling them.",
                action_hints.join("; ")
            ),
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "action": {
                        "type": "STRING",
                        "description": "The command to run.",
                        "enum": action_ids,
                    }
                },
                "required": ["action"]
            }
        }));
    }

    out.push(json!({
        "name": OPEN_APP,
        "description": "Open an application by the name the person said, whether or not it                        has a normal file path - installed Store apps, Terminal, Spotify. This is                        the one to call for 'open X' when X is a program rather than a document.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "name": {"type": "STRING", "description": "The application, in the person's words."}
            },
            "required": ["name"]
        }
    }));

    out.push(json!({
        "name": SEARCH_WEB,
        "description": "Search the web in the person's browser using the configured provider.                        Use it when the answer is not on this PC: prices, news, current facts.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "query": {"type": "STRING", "description": "What to search for."}
            },
            "required": ["query"]
        }
    }));

    out.push(json!({
        "name": NEX_SEARCH,
        "description": "Search this PC the way the panel does: applications, files, folders                        and Nex's own actions, ranked by what the person actually uses. Use this                        for 'find X' and 'open X' when you do not know the path - it is the same                        index the launcher searches, so it finds installed apps that the                        filesystem does not. Each result carries its path, which you can then                        pass to open_path.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "query": {"type": "STRING", "description": "What to look for, in the person's words."},
                "limit": {"type": "INTEGER", "description": "How many results, 1 to 12. Defaults to 5."}
            },
            "required": ["query"]
        }
    }));

    out.push(json!({
        "name": READ_LOGS,
        "description": "Read the most recent lines of Nex's own log, newest last. This is \
                       where a failure is recorded: if something in Nex misbehaves or the \
                       user asks why something did not happen, read this before explaining.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "lines": {
                    "type": "INTEGER",
                    "description": "How many lines from the end. Defaults to 40, capped at 400."
                },
                "filter": {
                    "type": "STRING",
                    "description": "Only return lines containing this text, case-insensitive. Optional."
                }
            },
            "required": []
        }
    }));

    out
}

/// Every panel command voice may use: the built-in list plus the power row.
///
/// The power verbs live in their own part of the panel rather than in
/// `built_in_actions()`, and "lock my PC" is exactly the sentence a person says
/// out loud, so they are named here.
pub(crate) fn action_catalogue() -> Vec<(&'static str, &'static str, &'static str)> {
    // Internal ids are things like `__nex_action_shutdown__`. Asking a model to
    // reproduce that spelling exactly is how the log shows two failed attempts
    // before the third landed; a plain word is both easier to say and easier to
    // get right.
    let mut out: Vec<(&'static str, &'static str, &'static str)> = crate::action_registry::built_in_actions()
        .iter()
        .map(|action| (friendly_name(action.id), action.title, action.subtitle))
        .collect();
    // Panel surfaces that are not in either list: they are window events, and a
    // person who says "open settings" means exactly this.
    out.extend_from_slice(NEX_COMMANDS);
    out.extend_from_slice(&[
        ("lock", "Lock", "Lock the screen"),
        ("sleep", "Sleep", "Put the PC to sleep"),
        (
            "shutdown",
            "Shut down",
            "Shut the PC down - irreversible, confirmed on screen",
        ),
        (
            "restart",
            "Restart",
            "Restart the PC - irreversible, confirmed on screen",
        ),
        (
            "sign_out",
            "Sign out",
            "Sign the user out - irreversible, confirmed on screen",
        ),
    ]);
    out
}

/// A plain word for a panel command: `__nex_action_shutdown__` becomes
/// `shutdown`, `__nex_action_clipboard_history__` becomes `clipboard_history`.
pub(crate) fn friendly_name(id: &str) -> &str {
    id.trim_start_matches("__nex_action_").trim_end_matches("__")
}

/// The internal id behind a name the model used, accepting both spellings.
pub(crate) fn resolve_action_id(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if let Some((id, _, _)) = action_catalogue().iter().find(|(id, _, _)| *id == trimmed) {
        return Some((*id).to_string());
    }
    // An internal id spoken or carried over from an older prompt still works.
    if trimmed.starts_with("__nex_action_") && is_known_action(trimmed) {
        return Some(trimmed.to_string());
    }
    let internal = format!("__nex_action_{trimmed}__");
    if is_known_action(&internal) {
        return Some(internal);
    }
    None
}

/// Commands that drive a Nex surface rather than a system action.
///
/// These are the features with no chat tool and no registry entry - settings, the
/// What's New view, media keys, game mode - and leaving them out is what makes a
/// voice layer feel like it only half knows the app.
pub(crate) const NEX_COMMANDS: &[(&str, &str, &str)] = &[
    ("open_settings", "Settings", "Open the Settings window"),
    ("whats_new", "What's new", "Show the release notes"),
    ("check_updates", "Check for updates", "Look for a new version now"),
    ("game_mode", "Game mode", "Turn game mode on or off"),
    ("play_pause", "Play or pause", "Play or pause whatever is playing"),
    ("next_track", "Next track", "Skip to the next track"),
    ("previous_track", "Previous track", "Go back a track"),
    ("mute", "Mute", "Mute or unmute system audio"),
];

/// Whether the id names a command Nex actually has.
pub(crate) fn is_known_action(id: &str) -> bool {
    let friendly = friendly_name(id);
    action_catalogue()
        .iter()
        .any(|(known, _, _)| *known == id || *known == friendly)
}

/// Map a declared name to the code that runs it. `None` means the call is not
/// one of ours and must be answered with an error rather than ignored, so the
/// model learns it cannot invent capabilities.
pub(crate) fn route(name: &str) -> Option<Route> {
    if name == READ_LOGS {
        return Some(Route::ReadLogs);
    }
    if name == RUN_NEX_ACTION {
        return Some(Route::BuiltinAction("")); // the action id arrives in the arguments
    }
    if name == NEX_SEARCH {
        return Some(Route::Search);
    }
    if name == OPEN_APP {
        return Some(Route::OpenApp);
    }
    if name == SEARCH_WEB {
        return Some(Route::WebSearch);
    }
    crate::chat_tools::all_tool_names()
        .iter()
        .find(|known| **known == name)
        .map(|known| Route::Chat(known))
}

/// Whether the user has to agree before this runs.
///
/// `run_nex_action` is always confirmed only for the power verbs; deciding that
/// needs the argument, so the caller checks the id with
/// [`action_requires_confirmation`].
pub(crate) fn requires_confirmation(name: &str) -> bool {
    matches!(
        name,
        "delete_path" | "run_command" | "move_path" | "edit_file"
    )
}

/// The irreversible panel commands.
pub(crate) fn action_requires_confirmation(action_id: &str) -> bool {
    matches!(
        action_id,
        crate::action_registry::ACTION_SHUTDOWN_ID
            | crate::action_registry::ACTION_RESTART_ID
            | crate::action_registry::ACTION_SIGN_OUT_ID
    )
}

/// Gemini's schema uses upper-case primitive names at every level.
fn uppercase_types(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(kind)) = map.get_mut("type") {
                *kind = kind.to_ascii_uppercase();
            }
            for child in map.values_mut() {
                uppercase_types(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                uppercase_types(item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared_names() -> Vec<String> {
        declarations()
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str).map(str::to_string))
            .collect()
    }

    #[test]
    fn every_declaration_has_a_name_and_a_description() {
        for declaration in declarations() {
            assert!(
                declaration.get("name").and_then(Value::as_str).is_some(),
                "a declaration without a name: {declaration}"
            );
            let description = declaration
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert!(
                description.len() > 20,
                "the model routes by description; this one says nothing: {declaration}"
            );
        }
    }

    #[test]
    fn no_two_tools_share_a_name() {
        let mut names = declared_names();
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), total, "duplicate tool names: {names:?}");
    }

    #[test]
    fn every_declared_tool_routes_somewhere() {
        for name in declared_names() {
            assert!(
                route(&name).is_some(),
                "{name} is offered to the model but nothing runs it"
            );
        }
    }

    #[test]
    fn every_chat_tool_is_offered() {
        for name in crate::chat_tools::all_tool_names() {
            assert!(
                declared_names().iter().any(|declared| declared == name),
                "chat tool {name} was never declared to the voice model"
            );
        }
    }

    #[test]
    fn the_power_row_is_reachable_by_voice() {
        for (id, _, _) in action_catalogue() {
            assert!(is_known_action(id), "{id} is listed but not recognised");
        }
        for name in ["lock", "sleep", "shutdown", "restart", "sign_out"] {
            let declaration = declarations()
                .into_iter()
                .find(|d| d.get("name").and_then(Value::as_str) == Some(RUN_NEX_ACTION))
                .expect("run_nex_action is declared");
            let ids = declaration["parameters"]["properties"]["action"]["enum"]
                .as_array()
                .expect("an enum of action ids");
            assert!(
                ids.iter().any(|value| value.as_str() == Some(name)),
                "{name} is not offered to the model"
            );
        }
        assert!(!is_known_action("__nex_action_invented__"));
    }

    #[test]
    fn every_panel_action_is_in_the_enum() {
        let declaration = declarations()
            .into_iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some(RUN_NEX_ACTION))
            .expect("run_nex_action is declared");
        let ids = declaration["parameters"]["properties"]["action"]["enum"]
            .as_array()
            .expect("an enum of action ids");
        for action in crate::action_registry::built_in_actions() {
            let name = friendly_name(action.id);
            assert!(
                ids.iter().any(|id| id.as_str() == Some(name)),
                "panel action {} is offered as {name}, which is not in the enum",
                action.title
            );
        }
    }

    #[test]
    fn schema_types_are_upper_case_for_the_api() {
        let declaration = declarations()
            .into_iter()
            .find(|d| d.get("name").and_then(Value::as_str) == Some("open_path"))
            .expect("open_path is declared");
        assert_eq!(declaration["parameters"]["type"], "OBJECT");
        assert_eq!(
            declaration["parameters"]["properties"]["path"]["type"],
            "STRING"
        );
    }

    #[test]
    fn destructive_verbs_ask_first() {
        assert!(requires_confirmation("delete_path"));
        assert!(requires_confirmation("run_command"));
        assert!(!requires_confirmation("open_path"));
        assert!(action_requires_confirmation(crate::action_registry::ACTION_SHUTDOWN_ID));
        assert!(!action_requires_confirmation(crate::action_registry::ACTION_LOCK_ID));
    }

    #[test]
    fn an_invented_tool_is_not_routed() {
        assert_eq!(route("format_c_drive"), None);
    }
}
