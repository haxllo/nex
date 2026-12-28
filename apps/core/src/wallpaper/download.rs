//! One explicit request per Apply. Never store the URL, follow a redirect,
//! run a page, or decode an arbitrary response in the UI.
use super::{Kind, Outcome, signature};
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::{IpAddr, ToSocketAddrs},
    path::PathBuf,
    time::Duration,
};
use url::Url;

const LIMIT: u64 = 128 * 1024 * 1024;
const BAD_LINK: &str = "Copy a direct HTTPS image or video link.";
const BAD_MEDIA: &str = "Expected a direct JPG, PNG, BMP, MP4 or WebM link.";
const TOO_LARGE: &str = "Choose media under 128 MiB.";
const CACHE: &str = "Could not save the wallpaper locally.";

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_link_local()
                && !ip.is_loopback()
                && !ip.is_documentation()
                && !matches!(
                    ip.octets(),
                    [0 | 224.., ..] | [100, 64..=127, ..] | [198, 18..=19, ..] | [192, 0, 0, _]
                )
        }
        IpAddr::V6(ip) => {
            (ip.segments()[0] & 0xe000) == 0x2000
                && !matches!(ip.segments(), [0x2001, 0 | 0xdb8, ..] | [0x2002, ..])
        }
    }
}

pub(super) fn address(link: &str) -> Outcome<Url> {
    if link.len() > 4096 || link.chars().any(char::is_control) {
        return Err(BAD_LINK);
    }
    let url = Url::parse(link.trim()).map_err(|_| BAD_LINK)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return Err(BAD_LINK);
    }
    Ok(url)
}

fn media_type(mime: &str, bytes: &[u8]) -> Outcome<&'static str> {
    let kind = signature(bytes).map_err(|_| BAD_MEDIA)?;
    match (mime.split(';').next().unwrap_or("").trim(), kind) {
        ("image/jpeg", Kind::Jpg) => Ok("jpg"),
        ("image/png", Kind::Png) => Ok("png"),
        ("image/bmp", Kind::Bmp) => Ok("bmp"),
        ("video/mp4", Kind::Mp4) => Ok("mp4"),
        ("video/webm", Kind::Webm) => Ok("webm"),
        _ => Err(BAD_MEDIA),
    }
}

pub(super) fn fetch(link: &str) -> Outcome<PathBuf> {
    let url = address(link)?;
    let client = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(45))
        .timeout_connect(Duration::from_secs(5))
        .resolver(|host: &str| Ok(host.to_socket_addrs()?.filter(|s| public(s.ip())).collect()))
        .build();
    let response = client
        .get(url.as_str())
        .call()
        .map_err(|_| "Could not download the wallpaper.")?;
    if response.status() != 200 {
        return Err(BAD_LINK);
    }
    if response
        .header("Content-Length")
        .and_then(|h| h.parse::<u64>().ok())
        .is_some_and(|n| n > LIMIT)
    {
        return Err(TOO_LARGE);
    }
    let mime = response.content_type().to_owned();
    let mut reader = response.into_reader().take(LIMIT + 1);
    let mut header = [0; 16];
    reader.read_exact(&mut header).map_err(|_| BAD_MEDIA)?;
    let ext = media_type(&mime, &header)?;
    let root = crate::config::stable_app_data_dir().join("wallpapers");
    fs::create_dir_all(&root).map_err(|_| CACHE)?;
    let temp = root.join("incoming.part");
    let result = (|| {
        let mut file = File::create(&temp).map_err(|_| CACHE)?;
        file.write_all(&header).map_err(|_| CACHE)?;
        let n = std::io::copy(&mut reader, &mut file).map_err(|_| "Download interrupted.")?;
        if n + header.len() as u64 > LIMIT {
            return Err(TOO_LARGE);
        }
        file.flush().map_err(|_| CACHE)?;
        drop(file);
        // Keep the previous file readable while its replacement starts.
        let path = (0..2)
            .map(|i| root.join(format!("background-{i}.{ext}")))
            .min_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
            .unwrap();
        fs::rename(&temp, &path).map_err(|_| CACHE)?;
        Ok(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_direct_https_media() {
        for link in [
            "file:///a.png",
            "http://example.org/",
            "https://u:p@example.org/",
            "https://example.org:1234/a.mp4",
            "data:text/html,<body>",
        ] {
            assert!(address(link).is_err());
        }
        for addr in [
            "127.0.0.1",
            "::1",
            "192.168.0.1",
            "169.254.169.254",
            "::ffff:127.0.0.1",
            "fd00::1",
        ] {
            assert!(!public(addr.parse().unwrap()));
        }
        assert!(address("https://example.org/picture?id=1").is_ok());
        assert!(media_type("image/png", b"<html>").is_err());
        assert!(media_type("text/html", b"\x89PNG\r\n\x1a\n").is_err());
        assert_eq!(media_type("video/mp4", b"\0\0\0\x18ftypisom"), Ok("mp4"));
    }
}
