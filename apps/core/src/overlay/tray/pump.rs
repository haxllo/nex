//! The thread creating the notification HWND must also dispatch its
//! messages. Sleep on both inputs; neither a timer nor a busy loop is needed.
use super::TrayClient;
use crate::overlay::shell_surface::recovery::{Access, Challenge, Guard, SHORTCUT};
use std::time::Instant;
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, mpsc},
};
use windows_sys::Win32::{
    Foundation::WAIT_FAILED,
    System::Threading::{CreateEventW, INFINITE, SetEvent},
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
        PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    },
};

enum Change {
    Visible(bool),
    GameMode(bool),
    Probe(Challenge),
    Stop,
}

pub(crate) struct TrayPump {
    tx: mpsc::Sender<Change>,
    wake: Arc<OwnedHandle>,
    pub(crate) guard: Guard,
}

impl TrayPump {
    pub(crate) fn start(mut client: TrayClient) -> io::Result<Self> {
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh, non-inheritable event. The last participant closes it.
        let wake = Arc::new(unsafe { OwnedHandle::from_raw_handle(event) });
        let worker = wake.clone();
        let guard = Guard::default();
        let proof = guard.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("nex-tray-updater".into())
            .spawn(move || {
                // On panic, WM_QUIT or a failed wait, the forwarder must not
                // accept old receipts even if the tray still exists in Explorer.
                struct Revoke(Guard);
                impl Drop for Revoke {
                    fn drop(&mut self) {
                        self.0.revoke();
                    }
                }
                let _revoke = Revoke(proof.clone());
                let mut tray = client.start();
                loop {
                    for change in rx.try_iter() {
                        match change {
                            Change::Stop => return,
                            Change::Probe(challenge) => {
                                if challenge.on && tray.is_none() && client.visible {
                                    tray = client.start();
                                }
                                let answer = tray.as_mut().map_or(Access::Lost, |icon| {
                                    icon.verify_restore(challenge.on, &proof)
                                });
                                proof.answer(challenge, answer);
                                if challenge.on && answer == Access::Lost {
                                    // Explorer may have restarted. Drop the old
                                    // registration and recreate on the next pulse.
                                    tray = None;
                                }
                            }
                            Change::Visible(show) => client.set_visible(&mut tray, show),
                            Change::GameMode(on) => {
                                client.remember_game_mode(on);
                                if let Some(icon) = &tray {
                                    icon.set_game_mode(on);
                                }
                            }
                        }
                    }
                    if !dispatch_pending(|message| unsafe {
                        TranslateMessage(message);
                        DispatchMessageW(message);
                    }) {
                        return;
                    }
                    // MWMO_INPUTAVAILABLE also wakes for messages that were
                    // observed but not removed by a modal tray menu.
                    let result = unsafe {
                        MsgWaitForMultipleObjectsEx(
                            1,
                            &worker.as_raw_handle(),
                            INFINITE,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        )
                    };
                    if result == WAIT_FAILED {
                        crate::runtime::log_warn("[nex] tray message wait failed");
                        return;
                    }
                }
            })?;
        Ok(Self { tx, wake, guard })
    }

    fn post(&self, change: Change) -> bool {
        self.tx.send(change).is_ok() && unsafe { SetEvent(self.wake.as_raw_handle()) != 0 }
    }

    pub(crate) fn recovery(&self, requested: bool, launcher: &str, now: Instant) -> Access {
        // A low-level launcher hook can own this chord even if Windows
        // accepted registration. Never steal it, including a live rebind.
        let conflict = requested
            && launcher.split('+').count() >= 4
            && crate::settings::validate_hotkey(launcher).as_deref() == Ok(SHORTCUT);
        if let Some(probe) = self.guard.challenge(requested && !conflict, now)
            && !self.post(Change::Probe(probe))
        {
            self.guard.revoke();
        }
        if conflict {
            Access::Conflict
        } else {
            self.guard.access(now)
        }
    }

    pub(crate) fn visible(&self, show: bool) {
        self.post(Change::Visible(show));
    }

    pub(crate) fn game_mode(&self, on: bool) {
        self.post(Change::GameMode(on));
    }
}

impl Drop for TrayPump {
    fn drop(&mut self) {
        self.guard.revoke();
        self.post(Change::Stop);
    }
}

fn dispatch_pending(mut dispatch: impl FnMut(&MSG)) -> bool {
    // Give queued control changes a turn even under sustained message traffic.
    for _ in 0..64 {
        let mut message = MSG::default();
        if unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            break;
        }
        if message.message == WM_QUIT {
            return false;
        }
        dispatch(&message);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{PostQuitMessage, PostThreadMessageW, WM_APP},
    };

    #[test]
    fn posted_messages_dispatch_and_quit_stops_the_owner_without_a_config_change() {
        // A private thread queue only. No real tray, hotkey or Explorer changes.
        std::thread::spawn(|| {
            assert!(dispatch_pending(|_| {})); // ensure queue creation
            assert_ne!(
                unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_APP + 18, 1, 0) },
                0
            );
            let mut seen = Vec::new();
            assert!(dispatch_pending(|msg| seen.push(msg.message)));
            assert_eq!(seen, [WM_APP + 18]);
            unsafe { PostQuitMessage(0) };
            assert!(!dispatch_pending(|_| panic!("must not dispatch WM_QUIT")));
        })
        .join()
        .unwrap();
    }
}
