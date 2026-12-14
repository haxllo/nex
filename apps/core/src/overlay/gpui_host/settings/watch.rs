//! One bounded, serial poll per successful folder edit. Only status from
//! the existing indexer counts; editing Settings never starts a second scan.
use std::time::Duration;
use crate::ipc::{INDEXER_ENDPOINT, IpcRequest, ipc_call_with_timeout};

pub(super) fn sample() -> Option<bool> {
    let request = IpcRequest::new("status", serde_json::Value::Null);
    let response = ipc_call_with_timeout(INDEXER_ENDPOINT, &request, Duration::from_secs(1)).ok()?;
    if !response.ok { return None; }
    response.result?.get("indexing")?.as_bool()
}

#[derive(Default)]
pub(super) struct Watch {
    seen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Waiting,
    Running,
    Idle,
    Unavailable,
    Timeout,
}

impl Watch {
    pub fn observe(&mut self, indexing: Option<bool>, elapsed: Duration) -> State {
        if elapsed >= Duration::from_secs(300) { return State::Timeout; }
        match indexing {
            None => State::Unavailable,
            Some(true) => {
                self.seen = true;
                State::Running
            }
            // The config poller may not have seen the edit on the first samples.
            Some(false) if !self.seen && elapsed < Duration::from_secs(8) => State::Waiting,
            Some(false) => State::Idle,
        }
    }
}

impl State {
    pub fn terminal(self) -> bool { matches!(self, Self::Idle | Self::Timeout) }

    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Folders saved. Waiting for the indexer…",
            Self::Running => "Updating the search index… You can close Settings.",
            Self::Idle => "Folders saved. Indexer idle.",
            Self::Unavailable => "Folders saved. Indexer not responding. Retrying…",
            Self::Timeout => "Folders saved. Index status unconfirmed.",
        }
    }
}

#[cfg(test)]
mod gpui_index_status_tests {
    use super::*;

    #[test]
    fn idle_before_the_config_poll_is_not_completion() {
        let mut watch = Watch::default();
        assert_eq!(watch.observe(Some(false), Duration::from_secs(2)), State::Waiting);
        assert_eq!(watch.observe(None, Duration::from_secs(3)), State::Unavailable);
        assert_eq!(watch.observe(Some(true), Duration::from_secs(4)), State::Running);
        assert_eq!(watch.observe(Some(false), Duration::from_secs(6)), State::Idle);
        assert_eq!(Watch::default().observe(Some(false), Duration::from_secs(8)), State::Idle);
        assert!(watch.observe(None, Duration::from_secs(300)).terminal());
    }
}
