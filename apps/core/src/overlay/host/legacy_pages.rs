//! Legacy WebView page embedding and its private protocol response.
//! Native builds compile this only for the negative asset test.

#[cfg(not(feature = "gpui-panel"))]
use wry::http::{Request, Response, header::CONTENT_TYPE};

// Only builds without GPUI embed the Settings page.
#[cfg(not(feature = "gpui-panel"))]
const SETTINGS_HTML: &str = include_str!("../../../assets/settings.html");
#[cfg(not(feature = "gpui-panel"))]
const SETTINGS_JS: &str = include_str!("../../../assets/settings.js");

/// Embedded web UI assets (premium dark cmdk UI).
#[cfg(not(feature = "gpui-panel"))]
const INDEX_HTML: &str = include_str!("../../../assets/index.html");
#[cfg(not(feature = "gpui-panel"))]
pub(crate) const STYLE_CSS: &str = include_str!("../../../assets/style.css");
#[cfg(not(feature = "gpui-panel"))]
const APP_JS: &str = include_str!("../../../assets/app.js");
#[cfg(not(feature = "gpui-panel"))]
const MEDIA_CLOCK_JS: &str = include_str!("../../../assets/media_clock.js");

// The AppBar page is absent from GPUI binaries, not just hidden at runtime.
#[cfg(not(feature = "gpui-panel"))]
const BAR_HTML: &str = include_str!("../../../assets/bar.html");
#[cfg(not(feature = "gpui-panel"))]
const BAR_CSS: &str = include_str!("../../../assets/bar.css");
#[cfg(not(feature = "gpui-panel"))]
const BAR_JS: &str = include_str!("../../../assets/bar.js");

/// Serve embedded UI assets.
#[cfg(not(feature = "gpui-panel"))]
pub(crate) fn serve_asset(
    request: Request<Vec<u8>>,
    acrylic_available: bool,
) -> Response<std::borrow::Cow<'static, [u8]>> {
    let path = request.uri().path().to_string();

    // Which of the bar's own files the page asked for, and whether it came back
    // for the script. A strip that never loads `bar.js` is a page that cannot
    // drop its surface, and the request is the only place that shows.
    if path.starts_with("/bar") {
        crate::logging::info(&format!("[nex][asset] {path}"));
    }

    let Some((content_type, body)) = embedded_page_asset(&path, acrylic_available) else {
        return not_found();
    };
    Response::builder()
        .header(CONTENT_TYPE, content_type)
        .header("Access-Control-Allow-Origin", "*")
        // A client must not reuse assets from an older running build.
        .header("Cache-Control", "no-store, must-revalidate")
        .body(body)
        .unwrap_or_else(|_| empty_response())
}

// Keep the asset mapping independently testable without importing Wry in a
// native build. In that build no legacy asset path is present.
#[cfg(any(test, not(feature = "gpui-panel")))]
fn embedded_page_asset(
    path: &str,
    _acrylic_available: bool,
) -> Option<(&'static str, std::borrow::Cow<'static, [u8]>)> {
    match path {
        #[cfg(not(feature = "gpui-panel"))]
        "/" | "/index.html" => {
            if _acrylic_available {
                // Set the glass theme before the linked stylesheet can paint.
                let html = INDEX_HTML.replacen(
                    "<html lang=\"en\" data-theme=\"dark\">",
                    "<html lang=\"en\" data-theme=\"dark\" data-native-material=\"acrylic\">",
                    1,
                );
                Some(("text/html", html.into_bytes().into()))
            } else {
                Some(("text/html", INDEX_HTML.as_bytes().into()))
            }
        }
        #[cfg(not(feature = "gpui-panel"))]
        "/style.css" => Some(("text/css", STYLE_CSS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/app.js" => Some(("text/javascript", APP_JS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/media_clock.js" => Some(("text/javascript", MEDIA_CLOCK_JS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/settings.html" => Some(("text/html", SETTINGS_HTML.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/settings.js" => Some(("text/javascript", SETTINGS_JS.as_bytes().into())),
        // The bar is a separate page in the same environment: a path filter on
        // the page name, not a second registration. Sharing the environment is
        // what keeps environment creation off the bar thread (it is not
        // concurrency-safe across threads sharing a user-data folder).
        #[cfg(not(feature = "gpui-panel"))]
        "/bar.html" => Some(("text/html", BAR_HTML.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/bar.css" => Some(("text/css", BAR_CSS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/bar.js" => Some(("text/javascript", BAR_JS.as_bytes().into())),
        _ => None,
    }
}

#[cfg(not(feature = "gpui-panel"))]
fn not_found() -> Response<std::borrow::Cow<'static, [u8]>> {
    Response::builder()
        .status(404)
        .body(std::borrow::Cow::Borrowed(&b""[..]))
        .unwrap_or_else(|_| empty_response())
}

#[cfg(not(feature = "gpui-panel"))]
fn empty_response() -> Response<std::borrow::Cow<'static, [u8]>> {
    Response::new(std::borrow::Cow::Borrowed(&b""[..]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn gpui_build_excludes_embedded_legacy_pages() {
        for path in [
            "bar.html", "bar.js", "bar.css", "settings.html", "settings.js",
            "", "index.html", "style.css", "app.js", "media_clock.js",
        ] {
            let path = format!("/{path}");
            let available = !cfg!(feature = "gpui-panel");
            assert_eq!(super::embedded_page_asset(&path, false).is_some(), available, "{path}");
            #[cfg(not(feature = "gpui-panel"))]
            {
                let request = wry::http::Request::builder()
                    .uri(format!("nexasset://localhost{path}"))
                    .body(Vec::new())
                    .unwrap();
                assert_eq!(super::serve_asset(request, false).status().as_u16(), 200, "{path}");
            }
        }
    }
}
