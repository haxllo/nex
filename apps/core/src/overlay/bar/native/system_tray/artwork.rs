//! Explorer's cache supplies artwork only. Never create an action from a
//! persisted entry. Resolve only live items and avoid ambiguous aliases.
use super::labels::{key, score};
use std::{
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::System::Registry::*;

struct Record {
    title: String,
    exe: String,
    path: String,
    bytes: Vec<u8>,
}
#[derive(Default)]
pub(super) struct Catalog(Vec<Record>);

fn snapshot(data: &[u8]) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Ico)
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    limits.max_alloc = Some(2 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?.into_rgba8();
    if !decoded.pixels().any(|p| p[3] > 0) {
        return None;
    }
    let mut out = std::io::Cursor::new(Vec::new());
    decoded.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn local_resource(path: &str) -> Option<Vec<u8>> {
    let bytes = path.as_bytes();
    if bytes.len() < 7
        || !bytes[0].is_ascii_alphabetic()
        || &bytes[1..3] != b":\\"
        || !path.to_ascii_lowercase().ends_with(".exe")
        || path[3..].contains(':')
    {
        return None;
    }
    let drive = [bytes[0] as u16, 58, 92, 0];
    if unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) } != 3 {
        return None;
    }
    crate::overlay::icons::private_extract_icons_png(path)
}
impl Catalog {
    pub(super) fn resolve(&self, tooltip: &str) -> Option<Arc<Vec<u8>>> {
        for line in tooltip.lines().take(2) {
            let live = key(line);
            let mut best = 0;
            let mut selected: Option<&Record> = None;
            let mut ambiguous = false;
            for record in &self.0 {
                let rank = score(&live, &record.title, &record.exe);
                if rank > best {
                    selected = Some(record);
                    ambiguous = false;
                    best = rank;
                } else if rank == best
                    && let Some(other) = selected
                {
                    if !record.path.eq_ignore_ascii_case(&other.path)
                        || (record.path.is_empty() && record.bytes != other.bytes)
                    {
                        ambiguous = true;
                    }
                    if other.bytes.is_empty() {
                        selected = Some(record);
                    }
                }
            }
            if !ambiguous
                && let Some(r) = selected
                && let Some(png) = snapshot(&r.bytes).or_else(|| local_resource(&r.path))
            {
                return Some(Arc::new(png));
            }
        }
        None
    }
}
pub(super) fn load() -> Catalog {
    let mut icons = Catalog::default();
    unsafe {
        let mut root = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows_sys::w!("Control Panel\\NotifyIconSettings"),
            0,
            KEY_READ,
            &mut root,
        ) != 0
        {
            return icons;
        }
        let mut bytes = vec![0u8; 128 * 1024];
        let mut remaining = 8 * 1024 * 1024;
        for index in 0..512 {
            let mut child = [0u16; 128];
            let mut len = 127;
            if RegEnumKeyExW(
                root,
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
            let read = |field| {
                let mut buf = [0u16; 1024];
                let mut size = std::mem::size_of_val(&buf) as u32;
                if RegGetValueW(
                    root,
                    child.as_ptr(),
                    field,
                    RRF_RT_REG_SZ,
                    null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut size,
                ) != 0
                {
                    return String::new();
                }
                String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)])
            };
            let title = key(read(windows_sys::w!("InitialTooltip"))
                .lines()
                .next()
                .unwrap_or_default());
            let path = read(windows_sys::w!("ExecutablePath"));
            let exe = key(std::path::Path::new(&path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default());
            if title.is_empty() && exe.is_empty() {
                continue;
            }
            let mut size = bytes.len() as u32;
            let data = if RegGetValueW(
                root,
                child.as_ptr(),
                windows_sys::w!("IconSnapshot"),
                RRF_RT_REG_BINARY,
                null_mut(),
                bytes.as_mut_ptr().cast(),
                &mut size,
            ) == 0
                && size <= remaining
            {
                remaining -= size;
                bytes[..size as usize].to_vec()
            } else {
                Vec::new()
            };
            icons.0.push(Record {
                title,
                exe,
                path,
                bytes: data,
            });
        }
        RegCloseKey(root);
    }
    icons
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_and_invisible_art_do_not_replace_a_fallback() {
        assert!(snapshot(b"invalid").is_none());
        for alpha in [0, 255] {
            let image = image::RgbaImage::from_pixel(16, 16, image::Rgba([5, 10, 15, alpha]));
            let mut out = std::io::Cursor::new(Vec::new());
            image.write_to(&mut out, image::ImageFormat::Png).unwrap();
            assert_eq!(snapshot(out.get_ref()).is_some(), alpha == 255);
        }
    }
    #[test]
    fn local_resources_exclude_remote_and_non_executable_paths() {
        for path in [
            r"\\server\share\app.exe",
            r"shell:AppsFolder",
            r"C:\example.lnk",
            r"C:\example:stream.exe",
        ] {
            assert!(local_resource(path).is_none());
        }
    }
}
