//! GPUI launcher chrome glyphs, matching the launcher artwork in index.html.
use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Svg, prelude::*, px, svg};

const GLYPHS: &[(&str, &str)] = &[
    ("controls-tools.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 6h14M5 12h14M5 18h14M9 4v4M15 10v4M11 16v4"/></svg>"#),
    ("controls-clock.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18M12 7v5l3 2"/></svg>"#),
    ("controls-calendar.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4M8 14h.01M12 14h.01M16 14h.01M8 18h.01M12 18h.01M16 18h.01"/></svg>"#),
    ("controls-calculator.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 3h14v18H5zM8 7h8M9 12h.1M15 12h.1M9 16h.1M15 16h.1"/></svg>"#),
    ("controls-snip.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M4 9V5h4M16 5h4v4M20 15v4h-4M8 19H4v-4M9 12h6M12 9v6"/></svg>"#),
    ("controls-more.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="4" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 12h.2M12 12h.2M19 12h.2"/></svg>"#),
    ("controls-external.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M13 4h7v7M20 4 10 14M9 5H5v14h14v-4"/></svg>"#),
    ("controls-monitor.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M3 4h18v13H3zM12 17v4M8 21h8"/></svg>"#),
    ("controls-bell.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 16h14l-2-3V9a5 5 0 0 0-10 0v4zM10 20h4"/></svg>"#),
    ("controls-close.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M6 6l12 12M6 18 18 6"/></svg>"#),
    ("controls-battery.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M2 7h17v10H2zM22 10v4M5 10v4M8 10v4M11 10v4"/></svg>"#),
    ("controls-mic.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="9" y="2.5" width="6" height="11" rx="3"/><path d="M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21M8.5 21h7"/></svg>"#),
    ("controls-camera.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M4 7.5A2.5 2.5 0 0 1 6.5 5h11A2.5 2.5 0 0 1 20 7.5v9a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5z"/><circle cx="12" cy="12" r="3.2"/></svg>"#),
    ("controls-sun.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M16.5 12a4.5 4.5 0 1 1-9 0a4.5 4.5 0 1 1 9 0M12 2v2M2 12h2M20 12h2M12 20v2M19.1 4.9l-1.4 1.4M6.3 6.3L4.9 4.9M4.9 19.1l1.4-1.4M17.7 17.7l1.4 1.4"/></svg>"#),
    ("controls-music.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M9 18V5l11-2v13M9 8l11-2"/><ellipse cx="6.5" cy="18.5" rx="2.5" ry="2"/><ellipse cx="17.5" cy="16.5" rx="2.5" ry="2"/></svg>"#),
    ("controls-mic-off.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M9 9V5a3 3 0 0 1 6 0v7M5.5 11a6.5 6.5 0 0 0 10.4 5.2M12 17.5V21M8.5 21h7M3 3l18 18"/></svg>"#),
    ("controls-moon.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M20.6 15.1A8.8 8.8 0 0 1 8.9 3.4a9 9 0 1 0 11.7 11.7Z"/></svg>"#),
    ("controls-focus.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><circle cx="11" cy="13" r="7"/><circle cx="11" cy="13" r="2"/><path d="M14.5 9.5l6-4.5-1.5 6.5-2-1.5-1.5 2z"/></svg>"#),
    ("controls-down.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 9l7 7 7-7"/></svg>"#),
    ("controls-back.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M15 5l-7 7 7 7"/></svg>"#),
    ("controls-brush.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M14.5 4.5l5 5-8.5 8.5-5-5zM6 16l-2 4 4-2M12 8l4 4"/></svg>"#),
    ("controls-picture.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="M21 15l-5-5-9 9"/></svg>"#),
    ("controls-picker.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M14.5 4.5l5 5M12 7l5 5-7.5 7.5-3-3zM6.5 16.5l-2 3 3-2M16 3l5 5"/><path d="M4 20l3-1"/></svg>"#),
    ("controls-access.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><circle cx="12" cy="5" r="2"/><path d="M5 9h14M12 7v6M9 13l-3 7M15 13l3 7M9 17h6"/></svg>"#),
    ("controls-leaf.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 19c0-8 5-13 14-14 0 9-5 14-14 14zM5 19l7-7"/></svg>"#),
    ("controls-speed.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M4 18a8 8 0 1 1 16 0M12 14l4-5M7 18h10"/></svg>"#),
    ("controls-cast.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M3.5 9V5h17v14h-5M3.5 13a6 6 0 0 1 6 6M3.5 16a3 3 0 0 1 3 3"/><circle cx="3.5" cy="19" r=".5" fill="white"/></svg>"#),
    ("controls-night.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M20.5 14A8 8 0 0 1 10 3.5a9 9 0 1 0 10.5 10.5ZM16.5 5v4M14.5 7h4"/></svg>"#),
    ("controls-task-view.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="3.5" y="4.5" width="12" height="11" rx="2"/><path d="M8.5 19.5h10a2 2 0 0 0 2-2v-9M4 9h11"/></svg>"#),
    ("controls-dock.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="3" y="6" width="18" height="12" rx="3"/><path d="M6.5 14h2M11 14h2M15.5 14h2"/></svg>"#),
    ("controls-mixer.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 3v9M5 18v3M3 15h4M12 3v2M12 11v10M10 8h4M19 3v9M19 18v3M17 15h4"/></svg>"#),
    ("controls-output.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6M18.5 6a8.5 8.5 0 0 1 0 12"/></svg>"#),
    ("controls-check.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M4 12l5 5L20 6"/></svg>"#),
    ("controls-next.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M9 5l7 7-7 7"/></svg>"#),
    ("controls-up.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M5 15l7-7 7 7"/></svg>"#),
    ("controls-home.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M4 7h4M14 7h6M4 17h10M20 17h0.01"/><circle cx="11" cy="7" r="2.5"/><circle cx="17" cy="17" r="2.5"/></svg>"#),
    ("bar-chevron.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"#),
    ("bar-search.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20.5 20.5-4.5-4.5"/></svg>"#),
    ("bar-wifi.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2 9a15 15 0 0 1 20 0M5.5 12.5a10 10 0 0 1 13 0M9 16a4.5 4.5 0 0 1 6 0M12 19.5h.01"/></svg>"#),
    ("bar-wifi-0.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2 8.5a15 15 0 0 1 20 0M5.5 12a10 10 0 0 1 12.5 0M16 16l5 5M21 16l-5 5"/></svg>"#),
    ("bar-wifi-1.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="19" r="1.2"/></svg>"#),
    ("bar-wifi-2.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 16a3.8 3.8 0 0 1 5 0"/><circle cx="12" cy="19" r="1.2"/></svg>"#),
    ("bar-wifi-3.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M6 13a8.5 8.5 0 0 1 12 0M9.5 16a3.8 3.8 0 0 1 5 0"/><circle cx="12" cy="19" r="1.2"/></svg>"#),
    ("bar-offline.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.6 2.6 4 5.6 4 9s-1.4 6.4-4 9c-2.6-2.6-4-5.6-4-9s1.4-6.4 4-9Z"/><path d="M4 4l16 16"/></svg>"#),
    ("bar-quit.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 12v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h7M16 3l6 6m0-6-6 6"/></svg>"#),
    ("bar-keyboard.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2 5h20v14H2zM6 9h.1M10 9h.1M14 9h.1M18 9h.1M6 12h.1M10 12h.1M14 12h.1M18 12h.1M8 15h8"/></svg>"#),
    ("bar-pointer.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M5 10a7 7 0 0 1 14 0v4a7 7 0 0 1-14 0zM12 7v3"/></svg>"#),
    ("bar-headset.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 16v-4a9 9 0 0 1 18 0v4M3 13h4v7H5a2 2 0 0 1-2-2zM21 13h-4v7h2a2 2 0 0 0 2-2z"/></svg>"#),
    ("bar-bolt.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2 5 14h6l-1 8 9-12h-6z"/></svg>"#),
    ("bar-wired.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="14.5" height="11" rx="2"/><path d="M6 19h6.5M9.25 15v4"/><rect x="18.5" y="4" width="3" height="7.5" rx="1"/><path d="M20 11.5V18"/></svg>"#),
    ("bar-bluetooth.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m7 7 10 10-5 5V2l5 5L7 17"/></svg>"#),
    ("bar-display.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>"#),
    ("bar-sound.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6M18.5 6a8.5 8.5 0 0 1 0 12"/></svg>"#),
    ("bar-volume-0.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/></svg>"#),
    ("bar-volume-1.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6"/></svg>"#),
    ("bar-volume-2.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6M18.5 6a8.5 8.5 0 0 1 0 12"/></svg>"#),
    ("bar-volume-3.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6M18.5 6a8.5 8.5 0 0 1 0 12M21 3a14 14 0 0 1 0 18"/></svg>"#),
    ("bar-muted.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1Z"/><path d="m16 9 5 5M21 9l-5 5"/></svg>"#),
    (
        "search-command.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" viewBox="0 0 24 24"><circle cx="11.7" cy="11.8" r="3.5"></circle><path d="M15.2 8.3v5.4a2.3 2.3 0 0 0 4.6 0v-1.9A8.1 8.1 0 1 0 15.5 19"></path></svg>"#,
    ),
    (
        "search.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"></circle><line x1="21" y1="21" x2="16.65" y2="16.65"></line></svg>"#,
    ),
    (
        "bar-butterfly.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="29 29 164 164"><path fill-rule="evenodd" fill="white" d="M57.6371 53C42.877 53 30.9116 65.7292 30.9116 81.4314C30.9116 94.5098 39.441 103.38 50.245 109.294L60.4802 114.98C53.9979 122.373 50.245 130.902 50.245 140.569C50.245 156.271 62.2104 169 76.9704 169C94.0293 169 104.833 153.078 111.088 140.569C107.108 131.471 104.833 121.804 104.833 111C104.833 99.0588 107.108 88.2549 111.088 79.1569L71.2842 56.8667C67.0763 54.3647 62.2999 53 57.6371 53ZM164.539 53C179.299 53 191.265 65.7292 191.265 81.4314C191.265 94.5098 182.735 103.38 171.931 109.294L161.696 114.98C168.178 122.373 171.931 130.902 171.931 140.569C171.931 156.271 159.966 169 145.206 169C128.147 169 117.343 153.078 111.088 140.569C115.068 131.471 117.343 121.804 117.343 111C117.343 99.0588 115.068 88.2549 111.088 79.1569L150.892 56.8667C155.1 54.3647 159.876 53 164.539 53Z"/></svg>"#,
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
    (
        "release-notes.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v3m0 12v3M3 12h3m12 0h3M5.6 5.6l2.1 2.1m8.6 8.6 2.1 2.1m0-12.8-2.1 2.1M7.7 16.3l-2.1 2.1"/></svg>"#,
    ),
    (
        "release-down.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 9 7 7 7-7"/></svg>"#,
    ),
    ("media-record.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 136 136"><g fill="none" stroke="white" opacity=".055"><circle cx="68" cy="68" r="3.5"/><circle cx="68" cy="68" r="7.0"/><circle cx="68" cy="68" r="10.5"/><circle cx="68" cy="68" r="14.0"/><circle cx="68" cy="68" r="17.5"/><circle cx="68" cy="68" r="21.0"/><circle cx="68" cy="68" r="24.5"/><circle cx="68" cy="68" r="28.0"/><circle cx="68" cy="68" r="31.5"/><circle cx="68" cy="68" r="35.0"/><circle cx="68" cy="68" r="38.5"/><circle cx="68" cy="68" r="42.0"/><circle cx="68" cy="68" r="45.5"/><circle cx="68" cy="68" r="49.0"/><circle cx="68" cy="68" r="52.5"/><circle cx="68" cy="68" r="56.0"/><circle cx="68" cy="68" r="59.5"/><circle cx="68" cy="68" r="63.0"/><circle cx="68" cy="68" r="66.5"/></g><path fill="white" opacity=".06" d="M68 68L20 20a68 68 0 0 1 25-16zM68 68l48 48a68 68 0 0 1-25 16z"/></svg>"#),
    ("media-prev.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M6 5h2v14H6zM20 5v14L9 12z"/></svg>"#),
    ("media-next.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M16 5h2v14h-2zM4 5v14l11-7z"/></svg>"#),
    ("media-play.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M8 5v14l11-7z"/></svg>"#),
    ("media-pause.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M6 5h4v14H6zM14 5h4v14h-4z"/></svg>"#),
    ("media-volume.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M3 9v6h4l5 5V4L7 9H3z"/><path d="M16 8.5a5 5 0 0 1 0 7" stroke="white" stroke-width="2" fill="none" stroke-linecap="round"/></svg>"#),
    ("media-muted.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="white"><path d="M3 9v6h4l5 5V4L7 9H3z"/><path d="M16 9l6 6M22 9l-6 6" stroke="white" stroke-width="2" fill="none" stroke-linecap="round"/></svg>"#),
    // Launcher result glyphs use the same paths as the legacy WebView.
    (
        "command-clipboard.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="4" width="14" height="17" rx="2.5"/><path d="M9 4.5V3.6a1.6 1.6 0 0 1 1.6 -1.6h2.8a1.6 1.6 0 0 1 1.6 1.6v0.9"/><line x1="8.6" y1="10" x2="15.4" y2="10"/><line x1="8.6" y1="13.5" x2="15.4" y2="13.5"/></svg>"#,
    ),
    (
        "command-logs.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="3.5" width="14" height="17" rx="2.5"/><line x1="8.6" y1="9.5" x2="15.4" y2="9.5"/><line x1="8.6" y1="13" x2="15.4" y2="13"/><line x1="8.6" y1="16.5" x2="12.4" y2="16.5"/></svg>"#,
    ),
    (
        "command-update.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M20 12a8 8 0 1 1-2.34-5.66"/><polyline points="20.5 3.5 20 8 15.5 7.4"/></svg>"#,
    ),
    (
        "command-uninstall.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 6.5h15"/><path d="M9.5 6.5V4.9a1.4 1.4 0 0 1 1.4 -1.4h2.2a1.4 1.4 0 0 1 1.4 1.4v1.6"/><path d="M6.2 6.6l0.9 13a1.6 1.6 0 0 0 1.6 1.4h6.6a1.6 1.6 0 0 0 1.6 -1.4l0.9 -13"/></svg>"#,
    ),
    (
        "command-folder.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6.2a1.8 1.8 0 0 1 1.8 -1.8h4.2l2.2 2.4h6.9a1.7 1.7 0 0 1 1.7 1.7v9.4a1.9 1.9 0 0 1-1.9 1.9H5.3a1.8 1.8 0 0 1-1.8 -1.8z"/></svg>"#,
    ),
    (
        "command-create_folder.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6.2a1.8 1.8 0 0 1 1.8 -1.8h4.2l2.2 2.4h6.9a1.7 1.7 0 0 1 1.7 1.7v9.4a1.9 1.9 0 0 1-1.9 1.9H5.3a1.8 1.8 0 0 1-1.8 -1.8z"/><line x1="12" y1="11.5" x2="12" y2="17.5"/><line x1="9" y1="14.5" x2="15" y2="14.5"/></svg>"#,
    ),
    (
        "command-file.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 3.8h7.2L18 8v11.2a1.3 1.3 0 0 1-1.3 1.3H7.8a1.3 1.3 0 0 1-1.3 -1.3z"/><polyline points="13.4 3.9 13.4 8.1 17.9 8.1"/></svg>"#,
    ),
    (
        "command-create_file.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 3.8h7.2L18 8v11.2a1.3 1.3 0 0 1-1.3 1.3H7.8a1.3 1.3 0 0 1-1.3 -1.3z"/><polyline points="13.4 3.9 13.4 8.1 17.9 8.1"/><line x1="10" y1="14.5" x2="14" y2="14.5"/><line x1="12" y1="12.5" x2="12" y2="16.5"/></svg>"#,
    ),
    ("power-back.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5"/><polyline points="12 19 5 12 12 5"/></svg>"#),
    ("power-lock.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="11" width="18" height="10" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></svg>"#),
    ("power-signout.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/></svg>"#),
    ("power-sleep.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>"#),
    ("power-restart.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><polyline points="23 4 23 10 17 10"/><polyline points="1 20 1 14 7 14"/><path d="M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15"/></svg>"#),
    ("power-shutdown.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M18.36 6.64a9 9 0 1 1-12.73 0"/><line x1="12" y1="2" x2="12" y2="12"/></svg>"#),
    ("power-cancel.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"#),
    ("power-button.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2v10"/><path d="M18.4 6.6a9 9 0 1 1-12.8 0"/></svg>"#),
    (
        "command-web.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8.2"/><path d="M4 12h16"/><path d="M12 3.8c2.6 2.3 3.9 5 3.9 8.2s-1.3 5.9-3.9 8.2c-2.6-2.3-3.9-5-3.9-8.2s1.3-5.9 3.9-8.2z"/></svg>"#,
    ),
    (
        "command-settings.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="7" x2="20" y2="7"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="17" x2="20" y2="17"/><circle cx="9" cy="7" r="2"/><circle cx="14.5" cy="12" r="2"/><circle cx="8" cy="17" r="2"/></svg>"#,
    ),
    (
        "command-generic.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12.6 3.2L6.4 12.4h4.4L9.8 20.8 17.6 9.6h-4.2z"/></svg>"#,
    ),
    (
        "show-apps.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><path d="M17.5 14v7M14 17.5h7"/></svg>"#,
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
