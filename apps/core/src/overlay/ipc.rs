//! Strictly-typed WebView IPC envelope.
//!
//! Both overlay windows (main launcher + settings) speak JSON over the
//! wry IPC bridge. This module defines the explicit message enums and
//! payload schemas both handlers deserialize into. Deserialization is
//! strict: malformed JSON, unknown message types, and unknown fields are
//! all rejected with a logged error instead of being silently coerced.
//!
//! Size caps live on the raw string (`MAX_IPC_BYTES`) and on the
//! variable-length string fields (`MAX_QUERY_CHARS`, `MAX_TITLE_CHARS`,
//! `MAX_PATH_CHARS`, `MAX_URL_CHARS`). The caps are intentionally
//! small multiples of the largest legitimate UI value: a query is a
//! single input line, titles/paths/URLs originate from rendered rows.

#![cfg(target_os = "windows")]

use serde::{Deserialize, Serialize};

/// Hard cap on the raw IPC body. The largest legitimate message is a
/// settings save (~1 KB of cfg JSON); 64 KiB leaves wide headroom while
/// bounding allocator work per message.
pub(crate) const MAX_IPC_BYTES: usize = 64 * 1024;
/// Most files the dropdown may attach in one message. Matches the attachment
/// cap the picker already enforces, so the two routes agree.
pub(crate) const MAX_ATTACH_PATHS: usize = 3;
/// Longest accepted search query (characters). The input box holds one line.
pub(crate) const MAX_QUERY_CHARS: usize = 1024;
/// Longest accepted title for pin/unpin/context actions (characters).
pub(crate) const MAX_TITLE_CHARS: usize = 1024;
/// Longest accepted filesystem path for quick-launch/context actions (characters).
pub(crate) const MAX_PATH_CHARS: usize = 32_768;
/// Longest accepted bookmark URL (characters).
pub(crate) const MAX_URL_CHARS: usize = 8192;
/// Longest accepted chat request ID.
pub(crate) const MAX_CHAT_REQUEST_ID_CHARS: usize = 128;
pub(crate) const MAX_CHAT_ATTACHMENTS: usize = 3;
pub(crate) const MAX_CHAT_ATTACHMENT_NAME_CHARS: usize = 128;
pub(crate) const MAX_CHAT_ATTACHMENT_BYTES: usize = 12 * 1024;
pub(crate) const MAX_CHAT_ATTACHMENTS_TOTAL_BYTES: usize = 20 * 1024;
/// Largest accepted row index for submit/select. Real lists hold at most
/// ~100 rows; this leaves wide headroom while keeping the `as usize`
/// cast at the call site loss-free on both 32- and 64-bit targets.
pub(crate) const MAX_RESULT_INDEX: u64 = 10_000;
/// Power actions the overlay page may request.
pub(crate) const KNOWN_POWER_ACTIONS: &[&str] =
    &["lock", "sleep", "shutdown", "restart", "signout"];
/// Transcript cards can open a displayed attachment path. Result menus use
/// typed, revision-checked resultAction, not renderer-provided shell targets.
pub(crate) const KNOWN_CONTEXT_ACTIONS: &[&str] = &["openpath"];

/// Why an IPC message was rejected. Returned to both call sites so they
/// can log a one-line reason; the page itself gets no error channel
/// (the IPC bridge is fire-and-forget by design).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IpcReject {
    /// Body exceeds `MAX_IPC_BYTES`.
    Oversize { bytes: usize },
    /// Body is not valid JSON.
    Malformed(String),
    /// `"t"` tag names no known variant.
    UnknownType(String),
    /// A known variant whose payload fails schema validation
    /// (unknown field, wrong type, or over-long string).
    BadPayload(String),
}

impl std::fmt::Display for IpcReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Oversize { bytes } => write!(f, "oversize ipc body ({bytes} bytes)"),
            Self::Malformed(e) => write!(f, "malformed ipc json: {e}"),
            Self::UnknownType(t) => write!(f, "unknown ipc message type: {t:?}"),
            Self::BadPayload(e) => write!(f, "bad ipc payload: {e}"),
        }
    }
}

fn check_len(value: &str, max_chars: usize, field: &str) -> Result<(), String> {
    if value.chars().count() > max_chars {
        return Err(format!("{field} exceeds {max_chars} chars"));
    }
    Ok(())
}

/// Empty payload for unit-like messages (`ready`, `escape`, ...). Rejects
/// any extra top-level field so `{"t":"ready","zzz":1}` is a `BadPayload`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoPayload {}

/// One folder's contents for the working-folder dropdown.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatListFolderPayload {
    pub path: String,
}

/// Files the user picked out of the dropdown, by path.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatAttachPathsPayload {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueryPayload {
    pub v: String,
    /// Wall-clock (epoch ms) the WebView fired its `input` event, and the
    /// keydown that caused it. Optional: an older webview or a paste may
    /// omit them. They exist so a slow first keystroke can be attributed to
    /// the WebView, the IPC hop or the search instead of guessed at.
    #[serde(default)]
    pub at: Option<i64>,
    #[serde(default)]
    pub key_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IndexPayload {
    pub v: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PaintedPayload {
    pub v: PaintedState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct PaintedState {
    pub show_id: u64,
    pub glass_native: bool,
    /// Milliseconds the page itself took from receiving the show state to
    /// acking the paint (CIQ-236). Optional so an older page still parses.
    #[serde(default)]
    pub since_recv_ms: u32,
    /// Milliseconds this ack spent between its first animation frame and the
    /// frame that ran the ack, i.e. the compositor's contribution.
    #[serde(default)]
    pub painted_gap_ms: u32,
}

/// Seek target in whole milliseconds.
/// Page heartbeat (CIQ-236): the page's own clock, sent every two seconds.
///
/// A gap in these is the only direct evidence that the renderer stopped
/// running while the panel was hidden, as opposed to the host being slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HeartbeatPayload {
    pub v: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SeekPayload {
    pub v: u64,
}

/// Master volume in whole percent (0–100).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VolumePayload {
    pub v: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TextPayload {
    pub v: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatPickerAddPayload {
    pub entries: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ChatConfigPayload {
    pub provider: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub clear_api_key: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatTurnPayload {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ChatAttachmentPayload {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ChatSendPayload {
    #[serde(default)]
    pub request_id: String,
    pub message: String,
    #[serde(default)]
    pub history: Vec<ChatTurnPayload>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachmentPayload>,
    #[serde(default)]
    pub include_pc_info: bool,
    /// The conversation's working folder, when the user set one. Passed
    /// straight through: the page owns it, and the chat loop resolves bare
    /// names against it before validating any path.
    #[serde(default)]
    pub scope: Option<String>,
    /// True for the one message after the folder was cleared, so the model can
    /// be told the folder it saw earlier is gone rather than assuming it.
    #[serde(default)]
    pub scope_cleared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ChatCancelPayload {
    #[serde(default)]
    pub request_id: String,
}

/// The user's answer to a suspended chat action.
///
/// `accept: false` and an omitted field are treated the same: the action is
/// discarded. Absence of a decision must never run something.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatConfirmActionPayload {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub accept: bool,
    /// Accept this and every remaining bypassable action in the same turn.
    /// Absent from older pages, which simply keeps asking.
    #[serde(default)]
    pub all: bool,
}

/// Resize payload: `{t:"resize", v:{v:h, immediate:bool}}` (current) or
/// `{t:"resize", v:h}` (legacy number-only).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResizeObject {
    pub v: f64,
    #[serde(default)]
    pub immediate: bool,
    /// Which page path asked for this height. Carried so the resize log can
    /// say who posted a request: two callers can disagree about the panel's
    /// height inside one frame, and a bare height cannot tell them apart.
    #[serde(default)]
    pub src: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub(crate) enum ResizeHeight {
    Object(ResizeObject),
    Bare(f64),
}

impl ResizeHeight {
    pub(crate) fn height_and_immediate(&self) -> (f64, bool) {
        match self {
            Self::Object(o) => (o.v, o.immediate),
            Self::Bare(h) => (*h, false),
        }
    }

    /// The page path that asked for this height, for the resize log.
    pub(crate) fn src(&self) -> &'static str {
        match self {
            Self::Object(ResizeObject { src: Some(tag), .. }) => match tag.as_str() {
                "sched" => "sched",
                "measure-shrink" => "measure-shrink",
                "measure-grow" => "measure-grow",
                "measure-expand" => "measure-expand",
                "whatsnew" => "whatsnew",
                _ => "unknown",
            },
            _ => "bare",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResizePayload {
    pub v: ResizeHeight,
}

/// The dock's measured box.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DockFrame {
    pub epoch: u32,
    pub w: f64,
    pub h: f64,
}

/// The dock's own size: its width hugs the icons, its height is the compact bar.
///
/// A separate message from the launcher's height-only resize: the dock is the
/// same window in another mode, and the launcher's width is fixed.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DockFramePayload {
    pub v: DockFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DockEpochPayload {
    pub v: std::num::NonZeroU32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DockInput {
    pub epoch: u32,
    pub target: crate::dock_snapshot::DockTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DockTargetPayload {
    pub v: DockInput,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BookmarkInner {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub remove: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BookmarkPayload {
    pub v: BookmarkInner,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContextInner {
    pub action: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContextPayload {
    pub v: ContextInner,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResultActionInner {
    pub revision: u64,
    pub index: u64,
    pub query: String,
    pub action: super::result_context::ResultAction,
    #[serde(default, rename = "uninstallRevision")]
    pub uninstall_revision: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResultActionPayload {
    pub v: ResultActionInner,
}

#[cfg(any(test, not(feature = "gpui-panel")))]
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavePayload {
    pub cfg: serde_json::Value,
}

/// Main overlay IPC envelope. `#[serde(tag = "t")]` routes on the type
/// tag; unknown tags fail the parse (surfaced as `UnknownType`). Payloads
/// are newtype struct variants so `deny_unknown_fields` rejects extra
/// fields on every message, including unit-like ones via `NoPayload`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t")]
pub(crate) enum OverlayMessage {
    #[serde(rename = "ready")]
    Ready(NoPayload),
    #[serde(rename = "query")]
    Query(QueryPayload),
    #[serde(rename = "submit")]
    Submit(IndexPayload),
    #[serde(rename = "select")]
    Select(IndexPayload),
    #[serde(rename = "escape")]
    Escape(NoPayload),
    #[serde(rename = "resize")]
    Resize(ResizePayload),
    #[serde(rename = "dockFrame")]
    DockFrame(DockFramePayload),
    #[serde(rename = "dockRecoveryAlive")]
    DockRecoveryAlive(DockEpochPayload),
    #[serde(rename = "dockAllApps")]
    DockAllApps(DockEpochPayload),
    #[serde(rename = "appsNext")]
    AppsNext(IndexPayload),
    #[serde(rename = "appsPrevious")]
    AppsPrevious(IndexPayload),
    #[serde(rename = "dockRestoreTaskbar")]
    DockRestoreTaskbar(DockEpochPayload),
    #[serde(rename = "dockActivate")]
    DockActivate(DockTargetPayload),
    #[serde(rename = "dockMinimize")]
    DockMinimize(DockTargetPayload),
    #[serde(rename = "dockClose")]
    DockClose(DockTargetPayload),
    #[serde(rename = "painted")]
    Painted(PaintedPayload),
    #[serde(rename = "heartbeat")]
    Heartbeat(HeartbeatPayload),
    #[serde(rename = "pin")]
    Pin(TextPayload),
    #[serde(rename = "unpin")]
    Unpin(TextPayload),
    #[serde(rename = "bookmark")]
    Bookmark(BookmarkPayload),
    #[serde(rename = "addToQuickLaunch")]
    AddToQuickLaunch(TextPayload),
    #[serde(rename = "launchQuickLaunch")]
    LaunchQuickLaunch(TextPayload),
    #[serde(rename = "powerAction")]
    PowerAction(TextPayload),
    #[serde(rename = "contextAction")]
    ContextAction(ContextPayload),
    #[serde(rename = "resultAction")]
    ResultAction(ResultActionPayload),
    #[serde(rename = "settings")]
    Settings(NoPayload),
    #[serde(rename = "checkUpdates")]
    CheckUpdates(NoPayload),
    #[serde(rename = "mediaToggle")]
    MediaToggle(NoPayload),
    #[serde(rename = "mediaNext")]
    MediaNext(NoPayload),
    #[serde(rename = "mediaPrev")]
    MediaPrev(NoPayload),
    #[serde(rename = "mediaRefresh")]
    MediaRefresh(NoPayload),
    #[serde(rename = "mediaSeek")]
    MediaSeek(SeekPayload),
    #[serde(rename = "mediaVolume")]
    MediaVolume(VolumePayload),
    #[serde(rename = "mediaMute")]
    MediaMute(NoPayload),
    #[serde(rename = "mediaSession")]
    MediaSession(TextPayload),
    #[serde(rename = "whatsNew")]
    WhatsNew(NoPayload),
    #[serde(rename = "whatsNewRelease")]
    WhatsNewRelease(NoPayload),
    /// The notes page has been painted with the panel visible. Sent on close,
    /// not on open: fetching something that never reached the screen must not
    /// record the version as read.
    #[serde(rename = "whatsNewSeen")]
    WhatsNewSeen(NoPayload),
    #[serde(rename = "chatState")]
    ChatState(NoPayload),
    #[serde(rename = "chatConfigure")]
    ChatConfigure(ChatConfigPayload),
    #[serde(rename = "chatFetchModels")]
    ChatFetchModels(ChatConfigPayload),
    #[serde(rename = "chatSend")]
    ChatSend(ChatSendPayload),
    #[serde(rename = "chatConnect")]
    ChatConnect(TextPayload),
    #[serde(rename = "chatDisconnect")]
    ChatDisconnect(NoPayload),
    #[serde(rename = "chatCancel")]
    ChatCancel(ChatCancelPayload),
    #[serde(rename = "chatConfirmAction")]
    ChatConfirmAction(ChatConfirmActionPayload),
    #[serde(rename = "chatPickFiles")]
    ChatPickFiles(NoPayload),
    #[serde(rename = "chatPickerNavigate")]
    ChatPickerNavigate(IndexPayload),
    #[serde(rename = "chatPickerUp")]
    ChatPickerUp(NoPayload),
    #[serde(rename = "chatPickerAdd")]
    ChatPickerAdd(ChatPickerAddPayload),
    /// List one folder for the working-folder dropdown. Separate from the
    /// attachment picker on purpose: the dropdown is a small anchored menu, and
    /// the picker is a modal that owns its own listing state.
    #[serde(rename = "chatListFolder")]
    ChatListFolder(ChatListFolderPayload),
    /// Attach files the user picked from the dropdown, by path rather than by
    /// picker id, because the dropdown has no picker listing.
    #[serde(rename = "chatAttachPaths")]
    ChatAttachPaths(ChatAttachPathsPayload),
    #[serde(rename = "chatPickerCancel")]
    ChatPickerCancel(NoPayload),
    #[serde(rename = "openExternal")]
    OpenExternal(TextPayload),
}

#[cfg(any(test, not(feature = "gpui-panel")))]
/// Settings-window IPC envelope. Deliberately separate from
/// [`OverlayMessage`] so a settings-only message can never be delivered
/// to the launcher handler and vice versa.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t")]
pub(crate) enum SettingsMessage {
    #[serde(rename = "save")]
    Save(SavePayload),
    #[serde(rename = "ready")]
    Ready(NoPayload),
    #[serde(rename = "recordHotkey")]
    RecordHotkey(NoPayload),
    #[serde(rename = "cancelRecord")]
    CancelRecord(NoPayload),
    #[serde(rename = "minimize")]
    Minimize(NoPayload),
    #[serde(rename = "close")]
    Close(NoPayload),
    #[serde(rename = "indexingStatus")]
    IndexingStatus(NoPayload),
}

/// Extract the `"t"` tag for error reporting when full parsing fails.
fn tag_of(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("t").and_then(|t| t.as_str()).map(str::to_string))
        .unwrap_or_default()
}

/// Strictly parse one main-overlay IPC body.
pub(crate) fn parse_overlay(body: &str) -> Result<OverlayMessage, IpcReject> {
    if body.len() > MAX_IPC_BYTES {
        return Err(IpcReject::Oversize { bytes: body.len() });
    }
    let tag = tag_of(body);
    const KNOWN: &[&str] = &[
        "ready",
        "query",
        "submit",
        "select",
        "escape",
        "resize",
        "dockFrame",
        "dockRecoveryAlive",
        "dockAllApps",
        "appsNext",
        "appsPrevious",
        "dockRestoreTaskbar",
        "dockActivate",
        "dockMinimize",
        "dockClose",
        "painted",
        "heartbeat",
        "pin",
        "unpin",
        "bookmark",
        "addToQuickLaunch",
        "launchQuickLaunch",
        "powerAction",
        "contextAction",
        "resultAction",
        "settings",
        "checkUpdates",
        "mediaToggle",
        "mediaNext",
        "mediaPrev",
        "mediaRefresh",
        "mediaSeek",
        "mediaVolume",
        "mediaMute",
        "mediaSession",
        "whatsNew",
        "whatsNewSeen",
        "chatState",
        "chatConfigure",
        "chatFetchModels",
        "chatSend",
        "chatConnect",
        "chatDisconnect",
        "chatCancel",
        "chatConfirmAction",
        "chatConfirmAction",
        "chatPickFiles",
        "chatListFolder",
        "chatAttachPaths",
        "chatPickerNavigate",
        "chatPickerUp",
        "chatPickerAdd",
        "chatPickerCancel",
        "openExternal",
    ];
    if !tag.is_empty() && !KNOWN.contains(&tag.as_str()) {
        return Err(IpcReject::UnknownType(tag));
    }
    let msg: OverlayMessage = serde_json::from_str(body).map_err(|e| {
        let text = e.to_string();
        if tag.is_empty() {
            IpcReject::Malformed(text)
        } else {
            // The envelope tag has already passed KNOWN. A serde "unknown
            // variant" here can be a nested enum (such as a result verb).
            IpcReject::BadPayload(text)
        }
    })?;
    match &msg {
        OverlayMessage::Query(p) => {
            check_len(&p.v, MAX_QUERY_CHARS, "query").map_err(IpcReject::BadPayload)?
        }
        OverlayMessage::Submit(p) | OverlayMessage::Select(p) => {
            if p.v > MAX_RESULT_INDEX {
                return Err(IpcReject::BadPayload(format!(
                    "row index {0} exceeds {MAX_RESULT_INDEX}",
                    p.v
                )));
            }
        }
        OverlayMessage::Resize(p) => {
            let (h, _) = p.v.height_and_immediate();
            if !h.is_finite() {
                return Err(IpcReject::BadPayload("resize height is not finite".into()));
            }
        }
        OverlayMessage::DockFrame(p) => {
            if p.v.epoch == 0
                || !p.v.w.is_finite()
                || !p.v.h.is_finite()
                || p.v.w <= 0.0
                || p.v.h <= 0.0
                || p.v.w > 4096.0
                || p.v.h > 4096.0
            {
                return Err(IpcReject::BadPayload("dock size out of range".into()));
            }
        }
        OverlayMessage::DockActivate(_)
        | OverlayMessage::DockMinimize(_)
        | OverlayMessage::DockClose(_) => {}
        OverlayMessage::ChatListFolder(p) => {
            check_len(&p.path, 4096, "folder path").map_err(IpcReject::BadPayload)?
        }
        OverlayMessage::ChatAttachPaths(p) => {
            if p.paths.len() > MAX_ATTACH_PATHS {
                return Err(IpcReject::BadPayload(format!(
                    "{} files chosen at once",
                    p.paths.len()
                )));
            }
            for path in &p.paths {
                check_len(path, 4096, "file path").map_err(IpcReject::BadPayload)?;
            }
        }
        OverlayMessage::MediaSeek(p) => {
            if p.v > 24 * 3600 * 1000 {
                return Err(IpcReject::BadPayload("seek position out of range".into()));
            }
        }
        OverlayMessage::MediaVolume(p) => {
            if p.v > 100 {
                return Err(IpcReject::BadPayload("volume percent out of range".into()));
            }
        }
        OverlayMessage::MediaSession(p) => {
            check_len(&p.v, 256, "media session key").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::OpenExternal(p) => {
            check_len(&p.v, 2048, "external URL").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::ChatPickerAdd(p) => {
            if p.entries.is_empty() || p.entries.len() > MAX_CHAT_ATTACHMENTS {
                return Err(IpcReject::BadPayload(format!(
                    "file selection must contain 1 to {MAX_CHAT_ATTACHMENTS} entries"
                )));
            }
            let mut ids = std::collections::HashSet::with_capacity(p.entries.len());
            if p.entries.iter().any(|id| !ids.insert(*id)) {
                return Err(IpcReject::BadPayload(
                    "file selection contains duplicate entries".into(),
                ));
            }
        }
        OverlayMessage::ChatConfigure(p) | OverlayMessage::ChatFetchModels(p) => {
            check_len(&p.provider, 32, "chat provider").map_err(IpcReject::BadPayload)?;
            check_len(&p.base_url, 2048, "chat provider URL").map_err(IpcReject::BadPayload)?;
            check_len(&p.model, 128, "chat model").map_err(IpcReject::BadPayload)?;
            check_len(&p.api_key, 4096, "chat API key").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::ChatSend(p) => {
            check_len(&p.request_id, MAX_CHAT_REQUEST_ID_CHARS, "chat request ID")
                .map_err(IpcReject::BadPayload)?;
            check_len(&p.message, 16_000, "chat message").map_err(IpcReject::BadPayload)?;
            if p.history.len() > 24 {
                return Err(IpcReject::BadPayload(
                    "chat history exceeds 24 turns".into(),
                ));
            }
            let mut total = 0usize;
            for turn in &p.history {
                check_len(&turn.role, 16, "chat role").map_err(IpcReject::BadPayload)?;
                check_len(&turn.content, 6000, "chat history content")
                    .map_err(IpcReject::BadPayload)?;
                total += turn.content.len();
            }
            if total > 40_000 {
                return Err(IpcReject::BadPayload("chat history is too large".into()));
            }
            if p.attachments.len() > MAX_CHAT_ATTACHMENTS {
                return Err(IpcReject::BadPayload("too many chat attachments".into()));
            }
            let mut attachment_bytes = 0usize;
            for attachment in &p.attachments {
                check_len(
                    &attachment.name,
                    MAX_CHAT_ATTACHMENT_NAME_CHARS,
                    "chat attachment name",
                )
                .map_err(IpcReject::BadPayload)?;
                if attachment.name.is_empty()
                    || attachment.name.contains('/')
                    || attachment.name.contains('\\')
                    || attachment.name.chars().any(char::is_control)
                {
                    return Err(IpcReject::BadPayload("invalid chat attachment name".into()));
                }
                if attachment.content.len() > MAX_CHAT_ATTACHMENT_BYTES {
                    return Err(IpcReject::BadPayload(
                        "chat attachment exceeds the per-file limit".into(),
                    ));
                }
                attachment_bytes += attachment.content.len();
            }
            if attachment_bytes > MAX_CHAT_ATTACHMENTS_TOTAL_BYTES {
                return Err(IpcReject::BadPayload(
                    "chat attachments exceed the total size limit".into(),
                ));
            }
        }
        OverlayMessage::ChatCancel(p) => {
            check_len(&p.request_id, MAX_CHAT_REQUEST_ID_CHARS, "chat request ID")
                .map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::ChatConfirmAction(p) => {
            check_len(&p.request_id, MAX_CHAT_REQUEST_ID_CHARS, "chat request ID")
                .map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::ChatConnect(p) => {
            check_len(&p.v, 32, "chat provider").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::Pin(p) | OverlayMessage::Unpin(p) => {
            check_len(&p.v, MAX_TITLE_CHARS, "pin target").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::AddToQuickLaunch(p) => {
            check_len(&p.v, MAX_PATH_CHARS, "quick-launch path").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::LaunchQuickLaunch(p) => {
            check_len(&p.v, MAX_PATH_CHARS, "quick-launch path").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::Bookmark(p) => {
            check_len(&p.v.title, MAX_TITLE_CHARS, "bookmark title")
                .map_err(IpcReject::BadPayload)?;
            check_len(&p.v.url, MAX_URL_CHARS, "bookmark url").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::PowerAction(p) => {
            check_len(&p.v, 32, "power action").map_err(IpcReject::BadPayload)?;
            if !KNOWN_POWER_ACTIONS.contains(&p.v.as_str()) {
                return Err(IpcReject::BadPayload(format!(
                    "unknown power action: {:?}",
                    p.v
                )));
            }
        }
        OverlayMessage::ResultAction(p) => {
            if p.v.index > MAX_RESULT_INDEX {
                return Err(IpcReject::BadPayload("result action index out of range".into()));
            }
            check_len(&p.v.query, MAX_QUERY_CHARS, "menu query").map_err(IpcReject::BadPayload)?;
        }
        OverlayMessage::ContextAction(p) => {
            check_len(&p.v.action, 64, "context action").map_err(IpcReject::BadPayload)?;
            if !KNOWN_CONTEXT_ACTIONS.contains(&p.v.action.as_str()) {
                return Err(IpcReject::BadPayload(format!(
                    "unknown context action: {:?}",
                    p.v.action
                )));
            }
            check_len(&p.v.title, MAX_TITLE_CHARS, "context title")
                .map_err(IpcReject::BadPayload)?;
            check_len(&p.v.path, MAX_PATH_CHARS, "context path").map_err(IpcReject::BadPayload)?;
        }
        _ => {}
    }
    Ok(msg)
}

/// Something the bar's page asks the runtime to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BarAction {
    /// Open the Nex settings window.
    Settings,
    /// Open Windows' own sound settings, where the output device is chosen.
    ///
    /// Switching the endpoint has no supported API - the only route is the
    /// undocumented `IPolicyConfig` - so the bar hands that one job to the page
    /// that owns it rather than calling an interface that can change shape
    /// between releases.
    SystemSound,
    /// Open Windows' network settings, for an adapter the bar cannot enable.
    SystemNetwork,
    /// Summon the panel - the same event a hotkey press sends.
    Search,
    /// Run the app or open the bookmark at this path.
    ///
    /// The path is the pin's identity - the same string `quick_launch.pinned`
    /// stores - so the strip cannot launch something the panel would not.
    Launch(String),
    /// Set the default output device's level, 0-100.
    Volume(u8),
    /// Set output mute.
    Mute(bool),
    /// Set the capture device's level, 0-100.
    MicVolume(u8),
    /// Set capture mute.
    MicMute(bool),
    /// Make one audio endpoint the system default, by MMDevice id.
    SetDevice(String),
    /// Remove one toast from the shell's notification history.
    DismissNotification(u32),
    /// Remove every toast.
    ClearNotifications,
    /// Switch a radio on or off: `radio|wifi|1`.
    Radio { kind: String, on: bool },
    /// Set one application's level: `appvolume|<session id>|<0-100>`.
    AppVolume { id: String, percent: u8 },
    /// Set the primary display's brightness, 0-100.
    Brightness(u8),
    /// Turn Windows' notification suppression on or off.
    Dnd(bool),
    /// Turn the dock's pointer auto-hide on or off.
    DockAutoHide(bool),
    /// Choose a row of the system menu by its id.
    ///
    /// The strip sends the id, not the label: a label is a word in one language and
    /// can be reworded, and the host must still know which row was chosen.
    Menu(String),
    /// A type the page sent that this build does not know. Reported, never acted on.
    Unknown(String),
}

/// Parse one bar-page IPC body as an action, or `None` when it is not one.
///
/// The bar's channel carries two kinds of traffic: the page reporting what it
/// applied, and the user asking for something. Only the second has a `t` of
/// `barAction`, so anything else returns `None` and the caller logs it as a
/// report - the page cannot summon a window by sending a stray message, and a
/// build that predates an action refuses it instead of guessing.
pub(crate) fn parse_bar_action(body: &str) -> Option<BarAction> {
    const MAX_BAR_IPC_BYTES: usize = 512;
    if body.is_empty() || body.len() > MAX_BAR_IPC_BYTES {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if value.get("t").and_then(|t| t.as_str()) != Some("barAction") {
        return None;
    }
    let action = value.get("action").and_then(|a| a.as_str())?;
    Some(match action {
        "settings" => BarAction::Settings,
        "search" => BarAction::Search,
        other => BarAction::Unknown(other.to_string()),
    })
}

/// A rectangle in device-independent pixels, as the page measured it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RectDips {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Something the page asked for that is not a named action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BarCommand {
    /// The popup is open and covers this rectangle. The host is being told where to
    /// make the window clickable, because the window is taller than the strip and
    /// the region is what decides where a click lands.
    Popup(RectDips),
    /// The popup closed: back to the strip alone.
    PopupClosed,
    Action(BarAction),
}

/// Parse one command from the page.
///
/// The popup's rectangle is measured in the page, because only the page knows how
/// tall its rows came out - a host that guessed would either clip the last row or
/// leave a strip of dead screen below the menu. The numbers are bounded and signed
/// (a monitor to the left of the primary has negative coordinates), and anything
/// out of range is refused rather than clamped into a plausible rectangle.
pub(crate) fn parse_bar_command(name: &str) -> Option<BarCommand> {
    const MAX_EDGE: i32 = 16_384;
    if let Some(rest) = name.strip_prefix("menuopen|") {
        let mut parts = rest.split(',');
        let mut next = || parts.next().and_then(|part| part.trim().parse::<i32>().ok());
        let (x, y, width, height) = (next()?, next()?, next()?, next()?);
        if width <= 0 || height <= 0 || width > MAX_EDGE || height > MAX_EDGE {
            return None;
        }
        if x.abs() > MAX_EDGE || y.abs() > MAX_EDGE {
            return None;
        }
        return Some(BarCommand::Popup(RectDips {
            x,
            y,
            width,
            height,
        }));
    }
    if name == "menuclosed" {
        return Some(BarCommand::PopupClosed);
    }
    Some(BarCommand::Action(parse_bar_action_path(name)))
}

/// Parse a bar action out of the name the page left behind.
///
/// The page cannot read this module and this module cannot read the page, so the
/// name is the whole contract: bounded, and anything unrecognised comes back as
/// `BarAction::Unknown` rather than being guessed at or silently dropped. The page
/// leaves one name in `window.__NEX_BAR_CMD__` and the host clears it as it takes
/// it, so a click cannot fire twice.
pub(crate) fn parse_bar_action_path(name: &str) -> BarAction {
    const MAX_NAME: usize = 64;
    /// A pinned target is a path, so it is bounded by what a path can be rather
    /// than by what an action name can be. Long enough for the deepest real path,
    /// short enough that a page cannot post its way into an allocation.
    const MAX_LAUNCH_PATH: usize = 1024;
    let name = name.trim();
    if name.len() > MAX_LAUNCH_PATH && !name.starts_with("launch|") {
        return BarAction::Unknown(name[..MAX_NAME].to_string());
    }
    if let Some(level) = name.strip_prefix("volume|") {
        return match level.trim().parse::<u8>() {
            Ok(percent) if percent <= 100 => BarAction::Volume(percent),
            // A level the machine cannot hold is refused, not clamped: clamping
            // would answer "150" with 100 and look like it worked.
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(muted) = name.strip_prefix("mute|") {
        return match muted.trim() {
            "1" => BarAction::Mute(true),
            "0" => BarAction::Mute(false),
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(level) = name.strip_prefix("micvolume|") {
        return match level.trim().parse::<u8>() {
            Ok(percent) if percent <= 100 => BarAction::MicVolume(percent),
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(muted) = name.strip_prefix("micmute|") {
        return match muted.trim() {
            "1" => BarAction::MicMute(true),
            "0" => BarAction::MicMute(false),
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(rest) = name.strip_prefix("radio|") {
        // `kind|on`: the kind is one of two words, and the state is one bit. Anything
        // else is refused rather than coerced, because a radio switched by a typo is a
        // network that disappears.
        let mut parts = rest.split('|');
        let kind = parts.next().unwrap_or("").trim();
        let on = parts.next().unwrap_or("").trim();
        let known = matches!(kind, "wifi" | "bluetooth");
        let state = match on {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        };
        return match (known, state, parts.next()) {
            (true, Some(on), None) => BarAction::Radio {
                kind: kind.to_string(),
                on,
            },
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(rest) = name.strip_prefix("appvolume|") {
        // The session identifier is a long opaque string, so it is split at the last
        // separator rather than assumed to have no separators of its own.
        let Some((id, level)) = rest.rsplit_once('|') else {
            return BarAction::Unknown(name.to_string());
        };
        let id = id.trim();
        if id.is_empty() || id.len() > MAX_LAUNCH_PATH {
            return BarAction::Unknown(name.to_string());
        }
        return match level.trim().parse::<u8>() {
            Ok(percent) if percent <= 100 => BarAction::AppVolume {
                id: id.to_string(),
                percent,
            },
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(id) = name.strip_prefix("setdevice|") {
        let id = id.trim();
        // An MMDevice id is a GUID-shaped string; the bound is the launch-path
        // one because it is the same class of opaque identifier.
        if id.is_empty() || id.len() > MAX_LAUNCH_PATH {
            return BarAction::Unknown(name.to_string());
        }
        return BarAction::SetDevice(id.to_string());
    }
    if let Some(level) = name.strip_prefix("brightness|") {
        return match level.trim().parse::<u8>() {
            Ok(percent) if percent <= 100 => BarAction::Brightness(percent),
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(value) = name.strip_prefix("dnd|") {
        return match value.trim() {
            "1" => BarAction::Dnd(true),
            "0" => BarAction::Dnd(false),
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(value) = name.strip_prefix("dockautohide|") {
        return match value.trim() {
            "1" => BarAction::DockAutoHide(true),
            "0" => BarAction::DockAutoHide(false),
            _ => BarAction::Unknown(name.to_string()),
        };
    }
    if let Some(id) = name.strip_prefix("dismiss|") {
        return match id.trim().parse::<u32>() {
            Ok(id) => BarAction::DismissNotification(id),
            Err(_) => BarAction::Unknown(name.to_string()),
        };
    }
    if name == "clear-notifications" {
        return BarAction::ClearNotifications;
    }
    if let Some(id) = name.strip_prefix("menu|") {
        let id = id.trim();
        if id.is_empty() || id.len() > MAX_NAME || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return BarAction::Unknown(name.to_string());
        }
        return BarAction::Menu(id.to_string());
    }
    if let Some(path) = name.strip_prefix("launch|") {
        let path = path.trim();
        if path.is_empty() || path.len() > MAX_LAUNCH_PATH {
            return BarAction::Unknown(name.to_string());
        }
        return BarAction::Launch(path.to_string());
    }
    match name {
        "settings" => BarAction::Settings,
        "search" => BarAction::Search,
        "system-sound" => BarAction::SystemSound,
        "system-network" => BarAction::SystemNetwork,
        other => BarAction::Unknown(other.to_string()),
    }
}

#[cfg(any(test, not(feature = "gpui-panel")))]
/// Strictly parse one settings-window IPC body.
pub(crate) fn parse_settings(body: &str) -> Result<SettingsMessage, IpcReject> {
    if body.len() > MAX_IPC_BYTES {
        return Err(IpcReject::Oversize { bytes: body.len() });
    }
    let tag = tag_of(body);
    const KNOWN: &[&str] = &[
        "save",
        "ready",
        "recordHotkey",
        "cancelRecord",
        "minimize",
        "close",
        "indexingStatus",
    ];
    if !tag.is_empty() && !KNOWN.contains(&tag.as_str()) {
        return Err(IpcReject::UnknownType(tag));
    }
    serde_json::from_str(body).map_err(|e| {
        let text = e.to_string();
        if tag.is_empty() {
            IpcReject::Malformed(text)
        } else if text.contains("unknown variant") {
            IpcReject::UnknownType(tag)
        } else {
            IpcReject::BadPayload(text)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_docks_own_size_and_refuses_nonsense() {
        match parse_overlay(r#"{"t":"dockFrame","v":{"epoch":3,"w":320,"h":60}}"#) {
            Ok(OverlayMessage::DockFrame(p)) if p.v.epoch == 3 && p.v.w == 320.0 && p.v.h == 60.0 => {}
            other => panic!("dock frame did not parse: {other:?}"),
        }
        assert!(matches!(
            parse_overlay(r#"{"t":"dockFrame","v":{"epoch":3,"w":0,"h":60}}"#),
            Err(IpcReject::BadPayload(_))
        ));
        for outdated in [r#"{"t":"dockresize","v":{"w":320,"h":60}}"#,
            r#"{"t":"dockPainted"}"#, r#"{"t":"dockFrame","v":{"w":320,"h":60}}"#,
            r#"{"t":"dockFrame","v":{"epoch":0,"w":320,"h":60}}"#] {
            assert!(parse_overlay(outdated).is_err());
        }
        for verb in ["dockRecoveryAlive", "dockRestoreTaskbar", "dockAllApps"] {
            assert!(parse_overlay(&format!(r#"{{"t":"{verb}","v":0}}"#)).is_err());
            assert!(parse_overlay(&format!(r#"{{"t":"{verb}","v":8}}"#)).is_ok());
        }
        for verb in ["dockActivate", "dockMinimize", "dockClose"] {
            assert!(parse_overlay(&format!(r#"{{"t":"{verb}","v":42}}"#)).is_err());
            assert!(parse_overlay(&format!(r#"{{"t":"{verb}","v":{{"hwnd":42,"pid":15,"thread":9,"generation":1}}}}"#)).is_err());
            assert!(parse_overlay(&format!(r#"{{"t":"{verb}","v":{{"epoch":3,"target":{{"hwnd":42,"pid":15,"thread":9,"generation":1}}}}}}"#)).is_ok());
        }
    }

    #[test]
    fn chat_provider_save_crosses_strict_ipc_boundary() {
        for clear in [false, true] {
            let body = serde_json::json!({
                "t": "chatConfigure", "provider": "openai-compatible",
                "baseUrl": "https://api.subq.ai/v1", "model": "subq-savant-1.4",
                "apiKey": "test-only-key", "clearApiKey": clear,
            }).to_string();
            let OverlayMessage::ChatConfigure(payload) = parse_overlay(&body).unwrap() else {
                panic!("expected chatConfigure");
            };
            assert_eq!(payload.clear_api_key, clear);
            // The host serializes the strict payload before forwarding it to chat.
            let forwarded = serde_json::to_string(&payload).unwrap();
            let request: crate::chat::ConfigureRequest = serde_json::from_str(&forwarded).unwrap();
            assert_eq!(request.clear_api_key, clear);
            assert_eq!(request.api_key, "test-only-key");
            assert_eq!(request.base_url, "https://api.subq.ai/v1");
        }
    }

    #[test]
    fn chat_provider_legacy_payload_keeps_key_by_default() {
        let body = r#"{"t":"chatConfigure","provider":"openai-compatible","apiKey":""}"#;
        let OverlayMessage::ChatConfigure(payload) = parse_overlay(body).unwrap() else {
            panic!("expected chatConfigure");
        };
        assert!(!payload.clear_api_key);
    }

    #[test]
    fn bar_action_paths_are_bounded_and_named() {
        assert_eq!(parse_bar_action_path("system-sound"), BarAction::SystemSound);
        assert_eq!(parse_bar_action_path("system-network"), BarAction::SystemNetwork);
        assert_eq!(parse_bar_action_path("dismiss|42"), BarAction::DismissNotification(42));
        assert_eq!(parse_bar_action_path("clear-notifications"), BarAction::ClearNotifications);
        assert_eq!(parse_bar_action_path("settings"), BarAction::Settings);
        assert_eq!(parse_bar_action_path("search"), BarAction::Search);
        assert_eq!(parse_bar_action_path("volume|42"), BarAction::Volume(42));
        assert_eq!(parse_bar_action_path("mute|1"), BarAction::Mute(true));
        assert_eq!(parse_bar_action_path("dnd|0"), BarAction::Dnd(false));
        assert_eq!(parse_bar_action_path("dockautohide|1"), BarAction::DockAutoHide(true));
        assert_eq!(parse_bar_action_path("brightness|70"), BarAction::Brightness(70));
        assert_eq!(
            parse_bar_action_path("menu|updates"),
            BarAction::Menu("updates".into())
        );
        // Out of range is refused, not clamped, and a malformed radio is not
        // coerced into one.
        assert!(matches!(parse_bar_action_path("volume|150"), BarAction::Unknown(_)));
        assert!(matches!(parse_bar_action_path("radio|wifi|x"), BarAction::Unknown(_)));
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(matches!(
            parse_overlay("{not json"),
            Err(IpcReject::Malformed(_))
        ));
        assert!(matches!(
            parse_settings("{not json"),
            Err(IpcReject::Malformed(_))
        ));
    }

    #[test]
    fn rejects_unknown_message_types() {
        assert_eq!(
            parse_overlay(r#"{"t":"bogus"}"#),
            Err(IpcReject::UnknownType("bogus".into()))
        );
        assert_eq!(
            parse_settings(r#"{"t":"query","v":"x"}"#),
            Err(IpcReject::UnknownType("query".into()))
        );
    }

    #[test]
    fn rejects_unknown_fields_everywhere() {
        assert!(matches!(
            parse_overlay(r#"{"t":"query","v":"x","zzz":1}"#),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(matches!(
            parse_overlay(r#"{"t":"ready","zzz":1}"#),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(matches!(
            parse_overlay(
                r#"{"t":"bookmark","v":{"title":"a","url":"https://x","remove":false,"zzz":1}}"#
            ),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(matches!(
            parse_settings(r#"{"t":"close","zzz":1}"#),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn rejects_oversize_bodies() {
        let big = format!(r#"{{"t":"query","v":"{}"}}"#, "x".repeat(MAX_IPC_BYTES));
        assert!(matches!(
            parse_overlay(&big),
            Err(IpcReject::Oversize { .. })
        ));
    }

    #[test]
    fn rejects_overlong_query_strings() {
        let big = format!(
            r#"{{"t":"query","v":"{}"}}"#,
            "q".repeat(MAX_QUERY_CHARS + 1)
        );
        assert!(matches!(parse_overlay(&big), Err(IpcReject::BadPayload(_))));
    }

    #[test]
    fn accepts_bare_and_object_resize_shapes() {
        assert_eq!(
            parse_overlay(r#"{"t":"resize","v":120.5}"#),
            Ok(OverlayMessage::Resize(ResizePayload {
                v: ResizeHeight::Bare(120.5)
            }))
        );
        assert_eq!(
            parse_overlay(r#"{"t":"resize","v":{"v":120.5,"immediate":true}}"#),
            Ok(OverlayMessage::Resize(ResizePayload {
                v: ResizeHeight::Object(ResizeObject {
                    v: 120.5,
                    immediate: true,
                    src: None
                })
            }))
        );
        // The page tags each request so the resize log can name the caller.
        assert_eq!(
            parse_overlay(r#"{"t":"resize","v":{"v":186,"immediate":true,"src":"sched"}}"#),
            Ok(OverlayMessage::Resize(ResizePayload {
                v: ResizeHeight::Object(ResizeObject {
                    v: 186.0,
                    immediate: true,
                    src: Some("sched".to_string())
                })
            }))
        );
        assert!(matches!(
            parse_overlay(r#"{"t":"resize","v":{"v":120.5,"bogus":1}}"#),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn settings_save_requires_cfg_object() {
        assert!(matches!(
            parse_settings(r#"{"t":"save"}"#),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn indexing_status_request_parses() {
        assert_eq!(
            parse_settings(r#"{"t":"indexingStatus"}"#),
            Ok(SettingsMessage::IndexingStatus(NoPayload {}))
        );
    }

    #[test]
    fn rejects_unknown_power_and_context_actions() {
        assert!(matches!(
            parse_overlay(r#"{"t":"powerAction","v":"reboot-system"}"#),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(matches!(
            parse_overlay(r#"{"t":"contextAction","v":{"action":"rm-rf","title":"a","path":"b"}}"#),
            Err(IpcReject::BadPayload(_))
        ));
        // Known actions still parse.
        assert!(parse_overlay(r#"{"t":"powerAction","v":"lock"}"#).is_ok());
        assert!(
            parse_overlay(
                r#"{"t":"contextAction","v":{"action":"openpath","title":"a","path":"b"}}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn gpui_result_menu_ipc_only_accepts_bounded_identity_and_typed_verb() {
        let payload = r#"{"revision":42,"index":3,"query":"term","action":"open"}"#;
        let envelope = |v: &str| format!(r#"{{"t":"resultAction","v":{v}}}"#);
        assert!(matches!(
            parse_overlay(&envelope(payload)),
            Ok(OverlayMessage::ResultAction(_))
        ));
        for bad in [
            payload.replace("42,", "42,\"path\":\"caller-chosen\","),
            payload.replace("3,", "99999,"),
            payload.replace("open", "openpath"),
            payload.replace("term", &"x".repeat(MAX_QUERY_CHARS + 1)),
        ] {
            assert!(matches!(
                parse_overlay(&envelope(&bad)),
                Err(IpcReject::BadPayload(_))
            ));
        }
        for action in ["runas", "uninstall", "openfolder", "copypath"] {
            let old = format!(
                r#"{{"t":"contextAction","v":{{"action":"{action}","title":"a","path":"b"}}}}"#
            );
            assert!(matches!(parse_overlay(&old), Err(IpcReject::BadPayload(_))));
        }
    }

    #[test]
    fn rejects_out_of_range_row_index_and_missing_fields() {
        assert!(matches!(
            parse_overlay(r#"{"t":"submit","v":99999}"#),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(matches!(
            parse_overlay(r#"{"t":"query"}"#),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(matches!(
            parse_overlay(r#"{"t":"submit"}"#),
            Err(IpcReject::BadPayload(_))
        ));
        assert!(parse_overlay(r#"{"t":"submit","v":3}"#).is_ok());
    }

    #[test]
    fn volume_percent_parses_and_rejects_over_100() {
        assert!(parse_overlay(r#"{"t":"mediaVolume","v":57}"#).is_ok());
        assert!(parse_overlay(r#"{"t":"mediaMute"}"#).is_ok());
        assert!(matches!(
            parse_overlay(r#"{"t":"mediaVolume","v":101}"#),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn chat_disconnect_request_parses() {
        assert_eq!(
            parse_overlay(r#"{"t":"chatDisconnect"}"#),
            Ok(OverlayMessage::ChatDisconnect(NoPayload {}))
        );
    }

    #[test]
    fn chat_file_picker_request_parses() {
        assert_eq!(
            parse_overlay(r#"{"t":"chatPickFiles"}"#),
            Ok(OverlayMessage::ChatPickFiles(NoPayload {}))
        );
    }

    #[test]
    fn working_folder_requests_parse_and_are_bounded() {
        assert_eq!(
            parse_overlay(r#"{"t":"chatListFolder","path":"G:\\Projects\\nex"}"#),
            Ok(OverlayMessage::ChatListFolder(ChatListFolderPayload {
                path: r"G:\Projects\nex".into(),
            }))
        );
        assert_eq!(
            parse_overlay(r#"{"t":"chatAttachPaths","paths":["G:\\a.txt"]}"#),
            Ok(OverlayMessage::ChatAttachPaths(ChatAttachPathsPayload {
                paths: vec![r"G:\a.txt".into()],
            }))
        );

        // The dropdown can only ever carry the attachment cap, so a message
        // listing more files than that is malformed rather than truncated.
        let many = (0..=MAX_ATTACH_PATHS)
            // Forward slashes on purpose: a path built with single backslashes
            // is not valid JSON (`\0` is an invalid escape) and that rejection
            // would hide the count check this test exists for.
            .map(|index| format!("\"C:/f{index}.txt\""))
            .collect::<Vec<_>>()
            .join(",");
        let body = format!(r#"{{"t":"chatAttachPaths","paths":[{many}]}}"#);
        let too_many = parse_overlay(&body);
        assert!(
            matches!(&too_many, Err(IpcReject::BadPayload(_))),
            "{too_many:?}"
        );

        // An over-long path is rejected before any filesystem call sees it.
        let body = format!(
            r#"{{"t":"chatListFolder","path":"{}"}}"#,
            "x".repeat(5000)
        );
        assert!(matches!(
            parse_overlay(&body),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn chat_request_ids_parse_and_are_bounded() {
        assert!(
            parse_overlay(r#"{"t":"chatSend","requestId":"req-1","message":"hello","history":[]}"#)
                .is_ok()
        );
        assert!(parse_overlay(r#"{"t":"chatCancel","requestId":"req-1"}"#).is_ok());
        assert!(parse_overlay(r#"{"t":"chatCancel"}"#).is_ok());
        let too_long = "x".repeat(MAX_CHAT_REQUEST_ID_CHARS + 1);
        assert!(matches!(
            parse_overlay(&format!(r#"{{"t":"chatCancel","requestId":"{too_long}"}}"#)),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn chat_attachments_enforce_file_count_and_size_limits() {
        let attachment = |index: usize, content: &str| {
            serde_json::json!({
                "name": format!("file{index}.txt"),
                "content": content,
            })
        };
        let send = |attachments: Vec<serde_json::Value>| {
            serde_json::json!({
                "t": "chatSend",
                "requestId": "request-1",
                "message": "summarize",
                "attachments": attachments,
            })
            .to_string()
        };

        let within_count = (0..MAX_CHAT_ATTACHMENTS)
            .map(|index| attachment(index, "hello"))
            .collect();
        assert!(parse_overlay(&send(within_count)).is_ok());

        let too_many = (0..=MAX_CHAT_ATTACHMENTS)
            .map(|index| attachment(index, "hello"))
            .collect();
        assert!(matches!(
            parse_overlay(&send(too_many)),
            Err(IpcReject::BadPayload(_))
        ));

        let half_limit = "x".repeat(MAX_CHAT_ATTACHMENTS_TOTAL_BYTES / 2);
        let at_total_limit = vec![attachment(0, &half_limit), attachment(1, &half_limit)];
        assert!(parse_overlay(&send(at_total_limit)).is_ok());

        let over_total_limit = vec![
            attachment(0, &half_limit),
            attachment(1, &half_limit),
            attachment(2, "x"),
        ];
        assert!(matches!(
            parse_overlay(&send(over_total_limit)),
            Err(IpcReject::BadPayload(_))
        ));

        let too_large = "x".repeat(MAX_CHAT_ATTACHMENT_BYTES + 1);
        assert!(matches!(
            parse_overlay(&send(vec![attachment(0, &too_large)])),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn chat_attachment_names_reject_paths() {
        assert!(matches!(
            parse_overlay(
                r#"{"t":"chatSend","requestId":"request-1","message":"summarize","attachments":[{"name":"../private.txt","content":"secret"}]}"#
            ),
            Err(IpcReject::BadPayload(_))
        ));
    }

    #[test]
    fn chat_pc_info_flag_still_parses() {
        // The composer no longer offers this toggle - facts are always
        // collected - but old payloads and any other writer must still
        // parse, so the field stays on the wire with a default.
        let OverlayMessage::ChatSend(without_opt_in) =
            parse_overlay(r#"{"t":"chatSend","requestId":"request-1","message":"hello"}"#).unwrap()
        else {
            panic!("expected chat send");
        };
        assert!(!without_opt_in.include_pc_info);

        let OverlayMessage::ChatSend(with_opt_in) = parse_overlay(
            r#"{"t":"chatSend","requestId":"request-1","message":"hello","includePcInfo":true}"#,
        )
        .unwrap() else {
            panic!("expected chat send");
        };
        assert!(with_opt_in.include_pc_info);
    }

    #[test]
    fn external_url_parses_and_rejects_overlong() {
        assert!(parse_overlay(r#"{"t":"openExternal","v":"https://example.com/x"}"#).is_ok());
        let big = format!(
            r#"{{"t":"openExternal","v":"https://example.com/{}"}}"#,
            "x".repeat(2048)
        );
        assert!(matches!(parse_overlay(&big), Err(IpcReject::BadPayload(_))));
    }

    #[test]
    fn whats_new_request_parses() {
        assert!(parse_overlay(r#"{"t":"whatsNew"}"#).is_ok());
    }

    // Reading and fetching are separate messages: the page asks for the notes,
    // and says later that they were on screen. Collapsing them into one is the
    // bug that made a hid panel spend the release without showing it.
    #[test]
    fn whats_new_seen_is_its_own_message() {
        let seen = parse_overlay(r#"{"t":"whatsNewSeen"}"#).expect("whatsNewSeen parses");
        assert!(matches!(seen, OverlayMessage::WhatsNewSeen(_)));
        assert!(!matches!(seen, OverlayMessage::WhatsNew(_)));
    }

    #[test]
    fn media_session_key_parses_and_rejects_overlong() {
        assert!(parse_overlay(r#"{"t":"mediaSession","v":"Spotify.exe_x!Spotify"}"#).is_ok());
        assert!(matches!(
            parse_overlay(&format!(
                r#"{{"t":"mediaSession","v":"{}"}}"#,
                "x".repeat(257)
            )),
            Err(IpcReject::BadPayload(_))
        ));
    }
}
