//! Disposable Windows fixture: synthetic Chat history in real WebView2 Local Storage.
#[cfg(all(windows, feature = "legacy-webview"))]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use std::{borrow::Cow, io, path::PathBuf, time::{Duration, Instant}};
    use tao::{event::Event, event_loop::{ControlFlow, EventLoopBuilder}, platform::run_return::EventLoopExtRunReturn, window::WindowBuilder};
    use wry::{WebContext, WebViewBuilder, http::Response};

    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        || std::env::var("GITHUB_REPOSITORY").as_deref() != Ok("haxllo/nex")
    {
        return Err(io::Error::other("Only run this fixture on a disposable GitHub runner").into());
    }

    let mut args = std::env::args_os().skip(1);
    let mode = args.next().and_then(|value| value.into_string().ok());
    let seed = match mode.as_deref() {
        Some("seed") => true,
        Some("verify") => false,
        _ => return Err(io::Error::other("Expected seed or verify").into()),
    };
    let profile = args.next().map(PathBuf::from).ok_or_else(|| io::Error::other("Missing fixture profile"))?;
    let runner_temp = PathBuf::from(std::env::var_os("RUNNER_TEMP").ok_or_else(|| io::Error::other("Missing RUNNER_TEMP"))?).canonicalize()?;
    std::fs::create_dir_all(&profile)?;
    let profile = profile.canonicalize()?;
    if !profile.starts_with(&runner_temp) || profile == runner_temp || args.next().is_some() {
        return Err(io::Error::other("Expected one profile inside RUNNER_TEMP").into());
    }

    const MARKER: &str = r#"[{"id":"fixture-transcript","messages":[{"role":"user","content":"Disposable Nex history marker"}]}]"#;
    // Use the legacy Launcher origin and Chat key. No authentication, remote
    // page, network model call, browser debugging port, or real conversation.
    let page = format!(
        "<!doctype html><meta charset=utf-8><script>\
         try {{ const payload={}; const key='nex.chat.history.v1';\
         if ({seed}) localStorage.setItem(key,payload);\
         setTimeout(()=>window.ipc.postMessage(localStorage.getItem(key)===payload?'pass':'mismatch'),250);\
         }} catch (_) {{ window.ipc.postMessage('storage-error'); }}\
         </script>",
        serde_json::to_string(MARKER)?
    );
    let mut events = EventLoopBuilder::<bool>::with_user_event().build();
    let proxy = events.create_proxy();
    let window = WindowBuilder::new().with_title("Nex synthetic storage fixture").build(&events)?;
    let mut context = WebContext::new(Some(profile));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("nexasset://localhost/")
        .with_custom_protocol("nexasset".into(), move |_, _| {
            Response::builder().header("Content-Type", "text/html; charset=utf-8")
                .body(Cow::Owned(page.as_bytes().to_vec())).expect("fixed response")
        })
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(request.body() == "pass");
        })
        .build(&window)?;
    let mut result = None;
    let deadline = Instant::now() + Duration::from_secs(25);
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::WaitUntil(deadline);
        if let Event::UserEvent(ok) = event {
            result = Some(ok);
            *flow = ControlFlow::Exit;
        } else if Instant::now() >= deadline {
            *flow = ControlFlow::Exit;
        }
    });
    drop(view);
    drop(context);
    match result {
        Some(true) => Ok(()),
        Some(false) => Err(io::Error::other("WebView2 did not read the expected synthetic transcript").into()),
        None => Err(io::Error::other("Timed out waiting for synthetic WebView2 storage receipt").into()),
    }
}

#[cfg(all(windows, feature = "legacy-webview"))]
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(not(all(windows, feature = "legacy-webview")))]
fn main() {
    eprintln!("This example requires Windows with the legacy WebView feature.");
    std::process::exit(1);
}
