//! The interactive compare window may grow beyond its WebView owner. Keep
//! its actual input target in the overlay family, without expanding the
//! WebView's hit rectangle or exempting clicks on a window covering it.
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{IsChild, IsWindowVisible},
};

static MIRROR: AtomicIsize = AtomicIsize::new(0);

/// Lives with the compare window's command receiver. Never register the
/// passive click-through mirror or the native-only launcher (already primary).
pub(super) struct Registration(isize);

impl Registration {
    pub(super) fn new(hwnd: isize) -> Self {
        MIRROR.store(hwnd, Ordering::Release);
        Self(hwnd)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = MIRROR.compare_exchange(self.0, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

pub(in crate::overlay) fn owns(target: impl FnOnce() -> HWND) -> bool {
    let mirror = MIRROR.load(Ordering::Acquire) as HWND;
    !mirror.is_null() && unsafe { IsWindowVisible(mirror) } != 0 && owns_target(mirror, target())
}

fn owns_target(mirror: HWND, target: HWND) -> bool {
    !target.is_null() && (target == mirror || unsafe { IsChild(mirror, target) } != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_CHILD, WS_POPUP},
    };

    #[test]
    fn gpui_reader_interior_is_inside_the_mirror_but_a_foreign_window_is_outside() {
        // Real HWND hierarchy, no UI shown, cursor movement or injected click.
        struct Hidden(HWND);
        impl Hidden {
            fn new(parent: HWND) -> Self {
                let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                let style = if parent.is_null() { WS_POPUP } else { WS_CHILD };
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        class.as_ptr(),
                        null_mut(),
                        style,
                        0,
                        0,
                        10,
                        10,
                        parent,
                        null_mut(),
                        GetModuleHandleW(null_mut()),
                        null_mut(),
                    )
                };
                assert!(!hwnd.is_null());
                Self(hwnd)
            }
        }
        impl Drop for Hidden {
            fn drop(&mut self) {
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
        let reader = Hidden::new(null_mut());
        let child = Hidden::new(reader.0);
        let other = Hidden::new(null_mut());
        assert!(owns_target(reader.0, reader.0));
        assert!(owns_target(reader.0, child.0));
        assert!(!owns_target(reader.0, other.0));
        assert!(!owns_target(reader.0, null_mut()));
    }
}
