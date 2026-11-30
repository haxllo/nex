//! Turning what the model asked for into the code that does it.
//!
//! This is the decision layer, kept apart from the voice thread so it can be
//! tested without a microphone or a socket. It answers one question: given a
//! function call the model made, which of Nex's own paths runs it?
//!
//! Three rules hold here, and each is a bug this file exists to prevent:
//!
//! * an unknown tool is reported as unknown, never guessed at, because a model
//!   that gets silence invents a success;
//! * a chat tool's arguments are validated by [`crate::chat_tools::RawToolCall`]
//!   rather than read by hand, so a spoken `open_path` is checked exactly as a
//!   typed one is;
//! * an irreversible panel command is named as such, so the caller can make the
//!   user press the button instead of the model deciding.

use serde_json::Value;

use super::protocol::FunctionCall;
use super::tools::{READ_LOGS, RUN_NEX_ACTION, action_requires_confirmation};

/// What to run for one function call.
#[derive(Debug, Clone)]
pub(crate) enum Plan {
    /// A chat tool, ready to be validated and run.
    Chat(crate::chat_tools::RawToolCall),
    /// A panel command, by id.
    Action {
        id: String,
        /// Whether the user must agree before it runs.
        confirm: bool,
    },
    /// The tail of the log.
    Logs { lines: usize, filter: Option<String> },
    /// A search over the panel's index.
    Search { query: String, limit: usize },
    /// Find an application and open it.
    OpenApp { name: String },
    /// Hand the query to the browser.
    WebSearch { query: String },
    /// Not ours, or not usable. The text is what the model is told.
    Refused(String),
}

/// Decide what one call means. Arguments are carried through, not interpreted:
/// interpretation belongs to the code that already owns it.
pub(crate) fn plan(call: &FunctionCall) -> Plan {
    match super::tools::route(&call.name) {
        None => Plan::Refused(format!("unknown tool: {}", call.name)),
        Some(super::tools::Route::OpenApp) => {
            let name = text_arg(call, "name");
            if name.is_empty() {
                return Plan::Refused("no application was named".into());
            }
            Plan::OpenApp { name }
        }
        Some(super::tools::Route::WebSearch) => {
            let query = text_arg(call, "query");
            if query.is_empty() {
                return Plan::Refused("no search terms were given".into());
            }
            Plan::WebSearch { query }
        }
        Some(super::tools::Route::Search) => {
            let query = call
                .args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            if query.is_empty() {
                return Plan::Refused("a search needs something to look for".to_string());
            }
            Plan::Search {
                query,
                limit: call
                    .args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(5)
                    .clamp(1, 12) as usize,
            }
        }
        Some(super::tools::Route::ReadLogs) => Plan::Logs {
            lines: call
                .args
                .get("lines")
                .and_then(Value::as_u64)
                .unwrap_or(40)
                .clamp(1, 400) as usize,
            filter: call
                .args
                .get("filter")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|filter| !filter.is_empty())
                .map(str::to_string),
        },
        Some(super::tools::Route::BuiltinAction(_)) => {
            let Some(id) = call.args.get("action").and_then(Value::as_str) else {
                return Plan::Refused(format!(
                    "{RUN_NEX_ACTION} needs an action id; none was given"
                ));
            };
            let Some(internal) = super::tools::resolve_action_id(id) else {
                return Plan::Refused(format!("unknown command: {id}"));
            };
            Plan::Action {
                confirm: action_requires_confirmation(&internal),
                id: internal,
            }
        }
        Some(super::tools::Route::Chat(_)) => {
            let mut args = call.args.clone();
            // The panel shows shell:AppsFolder\... rows, so the model copies
            // that prefix onto paths that are already real files. Strip it
            // rather than failing a path that is correct underneath.
            if let Some(path) = args.get("path").and_then(Value::as_str) {
                let cleaned = strip_shell_prefix(path);
                if cleaned != path {
                    args["path"] = Value::String(cleaned);
                }
            }
            if super::tools::requires_confirmation(&call.name) {
                // The chat path has its own confirmation; voice must not bypass
                // it by calling the tool directly.
                return Plan::Chat(crate::chat_tools::RawToolCall {
                    name: call.name.clone(),
                    arguments: args,
                    id: Some(call.id.clone()),
                });
            }
            Plan::Chat(crate::chat_tools::RawToolCall {
                name: call.name.clone(),
                arguments: args,
                id: Some(call.id.clone()),
            })
        }
    }
}

/// A trimmed string argument, or an empty string.
fn text_arg(call: &FunctionCall, key: &str) -> String {
    call.args
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// `shell:AppsFolder\C:\pathpp.exe` is the panel's row format, not a target of
/// its own: the real path is what follows.
fn strip_shell_prefix(path: &str) -> String {
    let trimmed = path.trim();
    for prefix in ["shell:AppsFolder\\", "shell:appsfolder\\"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = rest.trim();
            // Only when what follows is a real filesystem path, so a genuine
            // AUMID like "shell:AppsFolder\Spotify" is left alone.
            if rest.len() > 2 && rest.as_bytes()[1] == b':' {
                return rest.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// The last `lines` lines of `nex.log`, newest last, optionally filtered.
///
/// The whole file is not read into memory: an app that has been running for
/// weeks has a large log, and the model only ever needs the tail.
pub(crate) fn read_logs(lines: usize, filter: Option<&str>) -> String {
    use std::io::{BufRead, BufReader, Seek, SeekFrom};

    let path = crate::logging::logs_dir().join(crate::logging::LOG_FILE_NAME);
    let Ok(file) = std::fs::File::open(&path) else {
        return format!("There is no log file yet at {}.", path.display());
    };
    let length = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    // 256 KB of tail is far more than 400 lines, and bounded regardless of size.
    let window = length.min(256 * 1024);
    let mut reader = BufReader::new(file);
    if reader.seek(SeekFrom::Start(length - window)).is_err() {
        return "The log file could not be read.".to_string();
    }

    let needle = filter.map(str::to_ascii_lowercase);
    let mut collected: Vec<String> = Vec::new();
    for line in reader.lines().map_while(Result::ok) {
        if let Some(needle) = &needle {
            if !line.to_ascii_lowercase().contains(needle) {
                continue;
            }
        }
        collected.push(line);
        if collected.len() > lines * 8 {
            // Bound the scan even when every line matches.
            collected.drain(..collected.len() - lines * 4);
        }
    }
    if collected.is_empty() {
        return match filter {
            Some(filter) => format!("Nothing in the log mentions {filter:?}."),
            None => "The log is empty.".to_string(),
        };
    }
    let start = collected.len().saturating_sub(lines);
    collected[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, args: Value) -> FunctionCall {
        FunctionCall {
            id: "c1".to_string(),
            name: name.to_string(),
            args,
        }
    }

    #[test]
    fn a_chat_tool_is_carried_through_for_validation() {
        match plan(&call("open_path", json!({"path": "C:\\Windows"}))) {
            Plan::Chat(raw) => {
                assert_eq!(raw.name, "open_path");
                assert_eq!(raw.arguments["path"], "C:\\Windows");
                // The provider's id is kept so the answer can be matched to the
                // call that asked for it.
                assert_eq!(raw.id.as_deref(), Some("c1"));
            }
            other => panic!("expected a chat tool, got {other:?}"),
        }
    }

    #[test]
    fn a_panel_command_carries_its_confirmation_requirement() {
        match plan(&call(
            RUN_NEX_ACTION,
            json!({"action": crate::action_registry::ACTION_LOCK_ID}),
        )) {
            Plan::Action { confirm, .. } => assert!(!confirm),
            other => panic!("expected an action, got {other:?}"),
        }
        match plan(&call(
            RUN_NEX_ACTION,
            json!({"action": crate::action_registry::ACTION_SHUTDOWN_ID}),
        )) {
            Plan::Action { confirm, .. } => assert!(confirm, "shutdown must ask first"),
            other => panic!("expected an action, got {other:?}"),
        }
    }

    #[test]
    fn a_made_up_command_is_refused_by_name() {
        match plan(&call(RUN_NEX_ACTION, json!({"action": "format_c"}))) {
            Plan::Refused(text) => assert!(text.contains("format_c")),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn an_invented_tool_is_refused_rather_than_guessed() {
        match plan(&call("install_software", json!({}))) {
            Plan::Refused(text) => assert!(text.contains("install_software")),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn log_requests_are_bounded() {
        match plan(&call(READ_LOGS, json!({"lines": 10_000}))) {
            Plan::Logs { lines, .. } => assert_eq!(lines, 400),
            other => panic!("expected logs, got {other:?}"),
        }
        match plan(&call(READ_LOGS, json!({}))) {
            Plan::Logs { lines, filter } => {
                assert_eq!(lines, 40);
                assert!(filter.is_none());
            }
            other => panic!("expected logs, got {other:?}"),
        }
    }

    #[test]
    fn a_blank_filter_is_the_same_as_no_filter() {
        match plan(&call(READ_LOGS, json!({"filter": "   "}))) {
            Plan::Logs { filter, .. } => assert!(filter.is_none()),
            other => panic!("expected logs, got {other:?}"),
        }
    }

    #[test]
    fn reading_the_log_never_panics_without_one() {
        // Whether or not this machine has a log, the answer is a sentence.
        let text = read_logs(5, None);
        assert!(!text.is_empty());
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_search_carries_the_query_and_a_bounded_limit() {
        let call = FunctionCall {
            id: "s1".into(),
            name: crate::voice::tools::NEX_SEARCH.into(),
            args: json!({"query": "  tax return  ", "limit": 99}),
        };
        match plan(&call) {
            Plan::Search { query, limit } => {
                assert_eq!(query, "tax return", "the query is trimmed");
                assert_eq!(limit, 12, "an oversized limit is capped");
            }
            other => panic!("expected a search, got {other:?}"),
        }
    }

    #[test]
    fn a_search_with_nothing_to_look_for_is_refused() {
        let call = FunctionCall {
            id: "s2".into(),
            name: crate::voice::tools::NEX_SEARCH.into(),
            args: json!({"query": "   "}),
        };
        assert!(matches!(plan(&call), Plan::Refused(_)));
    }

    #[test]
    fn the_default_limit_is_small_enough_to_speak() {
        let call = FunctionCall {
            id: "s3".into(),
            name: crate::voice::tools::NEX_SEARCH.into(),
            args: json!({"query": "discord"}),
        };
        match plan(&call) {
            Plan::Search { limit, .. } => assert_eq!(limit, 5),
            other => panic!("expected a search, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod path_prefix_tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, args: Value) -> FunctionCall {
        FunctionCall {
            id: "p1".into(),
            name: name.into(),
            args,
        }
    }

    /// The panel shows `shell:AppsFolder\...` rows, so the model copies that
    /// prefix onto real paths. A path that exists underneath must not fail.
    #[test]
    fn a_shell_prefix_is_stripped_from_a_real_path() {
        let sep = std::path::MAIN_SEPARATOR;
        let prefixed = format!("shell:AppsFolder{sep}C:{sep}Users{sep}me{sep}Spotify.exe");
        let expected = format!("C:{sep}Users{sep}me{sep}Spotify.exe");
        let call = call("open_path", json!({ "path": prefixed }));
        match plan(&call) {
            Plan::Chat(raw) => assert_eq!(raw.arguments["path"], json!(expected)),
            other => panic!("expected a chat tool, got {other:?}"),
        }
    }

    /// A genuine AUMID has no drive path under it and must be left alone.
    #[test]
    fn a_real_aumid_keeps_its_prefix() {
        let sep = std::path::MAIN_SEPARATOR;
        let aumid = format!("shell:AppsFolder{sep}Spotify");
        let call = call("open_path", json!({ "path": aumid.clone() }));
        match plan(&call) {
            Plan::Chat(raw) => assert_eq!(raw.arguments["path"], json!(aumid)),
            other => panic!("expected a chat tool, got {other:?}"),
        }
    }
}
