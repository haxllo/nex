//! Explorer's optional snapshot cache is artwork only. Never start an
//! executable or construct a tray action from a persisted registration.
use std::{
    collections::HashMap,
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::System::Registry::*;

pub(super) fn load() -> HashMap<String, Arc<Vec<u8>>> {
    let mut icons = HashMap::new();
    unsafe {
        let mut key = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows_sys::w!("Control Panel\\NotifyIconSettings"),
            0,
            KEY_READ,
            &mut key,
        ) != 0
        {
            return icons;
        }
        let mut bytes = vec![0u8; 64 * 1024];
        for index in 0..512 {
            let mut child = [0u16; 128];
            let mut len = 127;
            if RegEnumKeyExW(
                key,
                index,
                child.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            ) != 0
            {
                break;
            }
            let mut title = [0u16; 512];
            let mut size = std::mem::size_of_val(&title) as u32;
            if RegGetValueW(
                key,
                child.as_ptr(),
                windows_sys::w!("InitialTooltip"),
                RRF_RT_REG_SZ,
                null_mut(),
                title.as_mut_ptr().cast(),
                &mut size,
            ) != 0
            {
                continue;
            }
            let name = String::from_utf16_lossy(&title[..(size as usize / 2).saturating_sub(1)]);
            let Some(line) = name.lines().next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let mut size = bytes.len() as u32;
            if RegGetValueW(
                key,
                child.as_ptr(),
                windows_sys::w!("IconSnapshot"),
                RRF_RT_REG_BINARY,
                null_mut(),
                bytes.as_mut_ptr().cast(),
                &mut size,
            ) != 0
            {
                continue;
            }
            let data = &bytes[..size as usize];
            if data.starts_with(b"\x89PNG\r\n\x1a\n")
                && data.len() >= 24
                && [16, 20].into_iter().all(|i| {
                    (1..=256).contains(&u32::from_be_bytes(data[i..i + 4].try_into().unwrap()))
                })
            {
                icons.insert(line.to_lowercase(), Arc::new(data.to_vec()));
            }
        }
        RegCloseKey(key);
    }
    icons
}
