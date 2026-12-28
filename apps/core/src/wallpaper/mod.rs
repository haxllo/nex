//! Windows owns still images. Only an explicitly selected video takes a
//! playback lease. The player is a separate mode of the native UI executable.
mod desktop;
mod download;
mod player;
pub use player::run as run_player;

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    time::Duration,
};
use windows::{
    Win32::{
        System::Com::*,
        UI::Shell::{DesktopWallpaper, IDesktopWallpaper},
    },
    core::{HSTRING, PCWSTR},
};

type Outcome<T> = Result<T, &'static str>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Jpg,
    Png,
    Bmp,
    Mp4,
    Webm,
}

fn signature(bytes: &[u8]) -> Outcome<Kind> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Ok(Kind::Jpg),
        b if b.starts_with(b"\x89PNG\r\n\x1a\n") => Ok(Kind::Png),
        b if b.starts_with(b"BM") => Ok(Kind::Bmp),
        b if b.get(4..8) == Some(b"ftyp") => Ok(Kind::Mp4),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => Ok(Kind::Webm),
        _ => Err("Choose a JPG, PNG, BMP, MP4 or WebM file."),
    }
}

fn inspect(path: &Path) -> Outcome<Kind> {
    let mut bytes = [0; 16];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| "Could not read this file.")?;
    let kind = signature(&bytes)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(
        (kind, ext.as_str()),
        (Kind::Jpg, "jpg" | "jpeg")
            | (Kind::Png, "png")
            | (Kind::Bmp, "bmp")
            | (Kind::Mp4, "mp4")
            | (Kind::Webm, "webm")
    ) {
        return Err("The file type does not match its extension.");
    }
    Ok(kind)
}

pub(crate) enum Request {
    File(PathBuf),
    Web(String),
    Stop,
    Windows,
}

pub(crate) fn web_host(link: &str) -> Outcome<String> {
    download::address(link).map(|u| u.host_str().unwrap_or_default().to_owned())
}

struct Lease(Child);
impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        for _ in 0..25 {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
static ACTIVE: Mutex<Option<Lease>> = Mutex::new(None);

pub(crate) fn active() -> bool {
    let mut slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if slot
        .as_mut()
        .is_some_and(|lease| matches!(lease.0.try_wait(), Ok(Some(_))))
    {
        *slot = None;
    }
    slot.is_some()
}

fn replace(next: Option<Lease>) {
    let old = std::mem::replace(&mut *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()), next);
    drop(old);
}

// Runs on a worker. Keep the old player alive until the replacement reports
// successful playback. Neither a failed launch nor a timeout loses the scene.
fn start(path: &Path) -> Outcome<Lease> {
    let name = path
        .to_str()
        .filter(|s| !s.contains(['\n', '\r']))
        .ok_or("Invalid video path.")?;
    let mut lease = Lease(
        Command::new(std::env::current_exe().map_err(|_| "Cannot find Nex.")?)
            .arg("--wallpaper-player")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|_| "Cannot open the video player.")?,
    );
    let pipe = lease.0.stdout.take().ok_or("Player unavailable.")?;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("wallpaper-ready".into())
        .spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(pipe).take(256).read_line(&mut line);
            let _ = tx.send(line);
        })
        .map_err(|_| "Cannot monitor the video player.")?;
    writeln!(
        lease.0.stdin.as_mut().ok_or("Player unavailable.")?,
        "{name}"
    )
    .map_err(|_| "Cannot start playback.")?;
    match rx
        .recv_timeout(Duration::from_secs(12))
        .as_deref()
        .map(str::trim)
    {
        Ok("ready") => Ok(lease),
        Ok("No compatible Explorer background layer.") => {
            Err("This Explorer layout cannot host video.")
        }
        Err(mpsc::RecvTimeoutError::Timeout) => Err("The player took too long to start."),
        _ => Err("Windows could not play the video. Try H.264 MP4."),
    }
}

fn picture(path: &Path) -> Outcome<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|_| "Wallpaper service unavailable.")?;
        let result = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
            .and_then(|shell| shell.SetWallpaper(PCWSTR::null(), &HSTRING::from(path.as_os_str())));
        CoUninitialize();
        result.map_err(|_| "Windows could not set this picture.")
    }
}

pub(crate) fn apply(request: Request) -> Outcome<&'static str> {
    // Settings can be reopened while a previous download or codec is still
    // starting. Never race two downloads into the same cache or play out of order.
    static CHANGES: Mutex<()> = Mutex::new(());
    let _guard = CHANGES.try_lock().map_err(|_| "A wallpaper change is already in progress.")?;
    let downloaded = matches!(request, Request::Web(_));
    let path = match request {
        Request::File(path) => path,
        Request::Web(link) => download::fetch(&link)?,
        Request::Stop => {
            replace(None);
            return Ok("Video stopped. Windows is showing your background.");
        }
        Request::Windows => {
            crate::action_executor::launch_open_target("ms-settings:personalization-background")
                .map_err(|_| "Could not open Windows Settings.")?;
            return Ok("Opened Windows background settings.");
        }
    };
    let result = apply_file(&path);
    if result.is_err() && downloaded {
        // A rejected download must not become the newest cache entry and
        // displace the last working wallpaper on the next attempt.
        let _ = std::fs::remove_file(path);
    }
    result
}

fn apply_file(path: &Path) -> Outcome<&'static str> {
    match inspect(path)? {
        Kind::Mp4 | Kind::Webm => {
            replace(Some(start(path)?));
            Ok("Muted video is playing until you stop it or quit Nex.")
        }
        _ => {
            picture(path)?;
            replace(None);
            Ok("Windows applied the picture to all displays.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_pages_and_disguised_files() {
        assert!(signature(b"<!DOCTYPE html>").is_err());
        assert_eq!(signature(b"\0\0\0\x18ftypisom").unwrap(), Kind::Mp4);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("not-video.mp4");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n12345678").unwrap();
        assert!(inspect(&path).is_err());
    }
}
