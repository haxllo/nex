//! DDC/CI takes a *physical monitor handle*, not an HMONITOR. An explicit
//! set may write; discovery, capabilities and periodic status reads never do.
pub(crate) fn as_percent(low: u32, value: u32, high: u32) -> Option<u8> {
    let span = u64::from(high.checked_sub(low)?);
    if span == 0 {
        return None;
    }
    let value = u64::from(value.clamp(low, high) - low);
    Some(((value * 100 + span / 2) / span) as u8)
}
pub(crate) fn as_level(low: u32, percent: u8, high: u32) -> Option<u32> {
    let span = u64::from(high.checked_sub(low)?);
    if span == 0 || percent > 100 {
        return None;
    }
    low.checked_add(((span * u64::from(percent) + 50) / 100) as u32)
}
#[cfg(windows)]
mod win {
    use windows_sys::Win32::{Devices::Display::*, Foundation::POINT, Graphics::Gdi::*};
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct Target {
        monitor: isize,
        device: [u16; 32],
    }
    impl Target {
        fn from_monitor(h: HMONITOR) -> Option<Self> {
            if h.is_null() {
                return None;
            }
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as _;
            (unsafe { GetMonitorInfoW(h, &mut info.monitorInfo) } != 0).then_some(Self {
                monitor: h as _,
                device: info.szDevice,
            })
        }
        pub(crate) fn for_window(hwnd: isize) -> Option<Self> {
            Self::from_monitor(unsafe { MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONULL) })
        }
        pub(crate) fn primary() -> Option<Self> {
            Self::from_monitor(unsafe {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            })
        }
        pub(crate) fn valid(self) -> bool {
            Self::from_monitor(self.monitor as _) == Some(self)
        }
    }
    /// The worker owns this exact OS handle until its target is revoked.
    pub(crate) struct Physical(PHYSICAL_MONITOR);
    impl Drop for Physical {
        fn drop(&mut self) {
            unsafe {
                DestroyPhysicalMonitor(self.0.hPhysicalMonitor);
            }
        }
    }
    impl Physical {
        pub(crate) fn open(t: Target) -> Option<Self> {
            if !t.valid() {
                return None;
            }
            let mut count = 0;
            // A logical monitor can cover several physical outputs (mirroring,
            // tiling). Don't pick a device the user never selected.
            if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(t.monitor as _, &mut count) } == 0
                || count != 1
            {
                return None;
            }
            let mut raw = PHYSICAL_MONITOR::default();
            if unsafe { GetPhysicalMonitorsFromHMONITOR(t.monitor as _, 1, &mut raw) } == 0 {
                return None;
            }
            let handle = Self(raw);
            let (mut caps, mut temp) = (0, 0);
            if unsafe { GetMonitorCapabilities(handle.0.hPhysicalMonitor, &mut caps, &mut temp) }
                == 0
                || caps & MC_CAPS_BRIGHTNESS == 0
            {
                return None;
            }
            Some(handle)
        }
        fn range(&self) -> Option<(u32, u32, u32)> {
            let (mut low, mut cur, mut high) = (0, 0, 0);
            (unsafe {
                GetMonitorBrightness(self.0.hPhysicalMonitor, &mut low, &mut cur, &mut high)
            } != 0
                && low < high)
                .then_some((low, cur, high))
        }
        pub(crate) fn level(&self) -> Option<u8> {
            let (lo, cur, hi) = self.range()?;
            super::as_percent(lo, cur, hi)
        }
        pub(crate) fn set(&self, percent: u8) -> Result<(), String> {
            let (lo, _, hi) = self.range().ok_or("display no longer reports brightness")?;
            let level = super::as_level(lo, percent, hi).ok_or("invalid brightness range")?;
            if unsafe { SetMonitorBrightness(self.0.hPhysicalMonitor, level) } == 0 {
                return Err("display refused the requested brightness".into());
            }
            Ok(())
        }
    }
}
#[cfg(windows)]
pub(crate) use win::{Physical, Target};
#[cfg(test)]
mod gpui_display_math_tests {
    use super::*;
    #[test]
    fn handles_nonzero_and_full_u32_ranges_without_overflow_or_extra_writes() {
        assert_eq!(as_percent(20, 30, 60), Some(25));
        assert_eq!(as_level(20, 25, 60), Some(30));
        assert_eq!(as_level(0, 100, u32::MAX), Some(u32::MAX));
        assert_eq!(as_percent(0, u32::MAX, u32::MAX), Some(100));
        assert!(
            as_level(0, 101, 100).is_none()
                && as_percent(5, 4, 5).is_none()
                && as_percent(9, 10, 5).is_none()
        );
    }
}
