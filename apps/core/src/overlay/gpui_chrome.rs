//! GPUI launcher chrome glyphs, matching the launcher artwork in index.html.
use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Svg, prelude::*, px, svg};

const GLYPHS: &[(&str, &str)] = &[
    (
        "search.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"></circle><line x1="21" y1="21" x2="16.65" y2="16.65"></line></svg>"#,
    ),
    (
        "brand.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 222 222"><path fill-rule="evenodd" fill="white" d="M0 69C0 30.8924 30.8924 0 69 0H153C191.108 0 222 30.8924 222 69V153C222 191.108 191.108 222 153 222H69C30.8924 222 0 191.108 0 153V69ZM57.6371 53C42.877 53 30.9116 65.7292 30.9116 81.4314C30.9116 94.5098 39.441 103.38 50.245 109.294L60.4802 114.98C53.9979 122.373 50.245 130.902 50.245 140.569C50.245 156.271 62.2104 169 76.9704 169C94.0293 169 104.833 153.078 111.088 140.569C107.108 131.471 104.833 121.804 104.833 111C104.833 99.0588 107.108 88.2549 111.088 79.1569L71.2842 56.8667C67.0763 54.3647 62.2999 53 57.6371 53ZM164.539 53C179.299 53 191.265 65.7292 191.265 81.4314C191.265 94.5098 182.735 103.38 171.931 109.294L161.696 114.98C168.178 122.373 171.931 130.902 171.931 140.569C171.931 156.271 159.966 169 145.206 169C128.147 169 117.343 153.078 111.088 140.569C115.068 131.471 117.343 121.804 117.343 111C117.343 99.0588 115.068 88.2549 111.088 79.1569L150.892 56.8667C155.1 54.3647 159.876 53 164.539 53Z"/></svg>"#,
    ),
    (
        "settings.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"#,
    ),
    (
        "github.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12"/></svg>"#,
    ),
    (
        "website.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><ellipse cx="12" cy="12" rx="4.4" ry="9"/></svg>"#,
    ),
    (
        "pin-prev.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"#,
    ),
    (
        "pin-next.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"#,
    ),
    (
        "bookmark.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18" fill="none" stroke="white" stroke-width="1.5" stroke-linejoin="round"><path d="M5 3V15L9 11L13 15V3Z"/></svg>"#,
    ),
    (
        "bookmark-filled.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18" fill="white"><path d="M5 3V15L9 11L13 15V3Z"/></svg>"#,
    ),
];

pub(super) struct LauncherAssets;

impl AssetSource for LauncherAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(GLYPHS
            .iter()
            .find_map(|&(key, svg)| (key == path).then(|| Cow::Borrowed(svg.as_bytes()))))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(GLYPHS
            .iter()
            .filter(|(key, _)| key.starts_with(path))
            .map(|&(key, _)| key.into())
            .collect())
    }
}

pub(super) fn glyph(path: &'static str, size: f32, color: gpui::Rgba) -> Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}
