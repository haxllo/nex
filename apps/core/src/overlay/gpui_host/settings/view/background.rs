//! Wallpaper is a separate, explicit action. A link is never fetched on
//! paste, on a category switch or when unrelated preferences are saved.
use super::*;
use crate::wallpaper::{self, Request};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Browse,
    Paste,
    Apply,
    Cancel,
    Stop,
    Windows,
}

impl Command {
    pub(super) const ALL: [Self; 6] = [
        Self::Browse,
        Self::Paste,
        Self::Apply,
        Self::Cancel,
        Self::Stop,
        Self::Windows,
    ];
}

pub(super) struct State {
    pending: Option<Request>,
    message: String,
    busy: bool,
    playing: bool,
}

impl State {
    pub(super) fn new() -> Self {
        let playing = wallpaper::active();
        Self {
            pending: None,
            busy: false,
            playing,
            message: if playing {
                "A muted video is playing for this session."
            } else {
                "Choose a picture or video, or paste a direct HTTPS media link."
            }
            .into(),
        }
    }

    pub(super) fn enabled(&self, command: Command) -> bool {
        if self.busy {
            return false;
        }
        match command {
            Command::Stop => self.playing && self.pending.is_none(),
            Command::Apply | Command::Cancel => self.pending.is_some(),
            _ => self.pending.is_none(),
        }
    }

    fn stage(&mut self, request: Request) {
        self.message = match &request {
            Request::File(path) => format!(
                "{} · Apply to all displays",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            Request::Web(link) => match wallpaper::web_host(link) {
                Ok(host) => format!("Download from {host} and apply to all displays?"),
                Err(reason) => {
                    self.message = reason.into();
                    return;
                }
            },
            _ => return,
        };
        self.pending = Some(request);
    }
}

impl Settings {
    pub(super) fn background_action(&mut self, command: Command, cx: &mut Context<Self>) {
        let request = match command {
            Command::Browse => {
                self.picking = true;
                let result = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Choose wallpaper".into()),
                });
                cx.spawn(async move |this, cx| {
                    let paths = result.await;
                    let _ = this.update(cx, |view, cx| {
                        view.picking = false;
                        match paths {
                            Ok(Ok(Some(paths))) => {
                                if let Some(path) = paths.into_iter().next() {
                                    view.wallpaper.stage(Request::File(path));
                                    view.selected = Some(Action::Wallpaper(Command::Apply));
                                }
                            }
                            Ok(Ok(None)) => {}
                            _ => view.wallpaper.message = "Could not open the file picker.".into(),
                        }
                        cx.notify();
                    });
                })
                .detach();
                return;
            }
            Command::Paste => {
                let link = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                self.wallpaper.stage(Request::Web(link));
                if self.wallpaper.pending.is_some() {
                    self.selected = Some(Action::Wallpaper(Command::Apply));
                }
                return;
            }
            Command::Apply => {
                let Some(request) = self.wallpaper.pending.take() else {
                    return;
                };
                request
            }
            Command::Cancel => {
                self.wallpaper = State::new();
                self.selected = Some(Action::Wallpaper(Command::Browse));
                return;
            }
            Command::Windows => Request::Windows,
            Command::Stop => Request::Stop,
        };
        self.selected = None;
        self.wallpaper.busy = true;
        self.wallpaper.message = if matches!(request, Request::Web(_)) {
            "Downloading media…"
        } else {
            "Working…"
        }
        .into();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { wallpaper::apply(request) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.wallpaper = State::new();
                view.wallpaper.message = result.unwrap_or_else(|message| message).into();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn background_row(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut actions = div().flex().items_center().gap(px(6.)).flex_wrap();
        for (command, label) in [
            (Command::Browse, "Choose file"),
            (Command::Paste, "Paste link"),
            (Command::Apply, "Apply wallpaper"),
            (Command::Cancel, "Cancel"),
            (Command::Stop, "Stop video"),
            (Command::Windows, "Windows Settings"),
        ] {
            if self.wallpaper.enabled(command) {
                actions = actions.child(self.button(Action::Wallpaper(command), label, t, cx));
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .py(px(10.))
            .flex_shrink_0()
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(t.text_dim)
                    .child(self.wallpaper.message.clone()),
            )
            .child(actions)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staging_never_fetches_a_link_or_exposes_it_in_feedback() {
        let mut state = State::new();
        state.stage(Request::Web("https://example.org/name?secret=token".into()));
        assert!(state.enabled(Command::Apply));
        assert!(state.enabled(Command::Cancel));
        assert!(!state.enabled(Command::Paste));
        assert!(!state.message.contains("secret"));
        state.busy = true;
        assert!(Command::ALL.into_iter().all(|cmd| !state.enabled(cmd)));
    }
}
