# GPUI migration

Status: in progress. The WebView2 panel still ships; GPUI runs beside it behind
an off-by-default feature. Tracking issues are GitHub #526-#538 (Linear
CIQ-355-CIQ-367) in the **GPUI migration** milestone.

## Why

The panel is the product's whole visible surface, and it is currently HTML in a
WebView2 control. GPUI renders natively on the GPU, opens the window in ~0.3 s,
and costs a fraction of the memory:

| Metric | WebView2 panel (master, measured 2026-12-09) | GPUI window |
|---|---|---|
| Working set, UI side | ~534 MB (118.9 MB process + 415.2 MB across 7 webview processes) | ~43 MB |
| Event loop | tao owns the main thread | GPUI owns its own thread, tao keeps the main one |
| Warm show | - | zero repaints; the DComp surface is retained |
| Warm keystroke-to-render | - | 14.5-21.5 ms (release, vsync cadence) |

These are one-machine numbers from the spike (#526); re-measure before quoting
them as final.

## Where the code lives

Everything is gated by the `gpui-panel` feature in `apps/core`, off by default:

- `overlay/gpui_host.rs` - the GPUI application, its window, Win32 styling and
  the show/hide mirroring.
- `overlay/gpui_theme.rs` - design tokens ported from `style.css`, with
  `with_glass_ink` for the runtime `color-mix` rules.
- `overlay/gpui_widgets.rs` - panel primitives (icon slot, pill, result row,
  search field).
- `overlay/icons.rs` - the shared icon cache; `load_batch_off_thread`,
  `removal_epoch` and `holds` exist for the GPUI view and are feature-gated.

Run it with `NEX_GPUI_SPIKE=1`; the window is click-through and never
activating, so the WebView panel keeps input until GPUI replaces it.

## Architecture during the migration

- GPUI runs its event loop on a secondary thread. The tao loop stays the owner
  of the panel HWND, hotkeys, tray and glass presenter.
- The GPUI window mirrors the panel's final rect on show and hides with it
  (`gpui_host::set_visible`, called from the show/hide paths in
  `overlay/host.rs`).
- The glass is a separate top-level window and is unchanged; the GPUI window is
  a sibling above the panel.
- The host stays the authority: views ask, the host decides. The JSON state push
  is not replaced yet.

## Icon pipeline (CIQ-360, #531)

The page receives icons as base64 `data:` URIs inside the JSON state push.
The GPUI window never does: it reads PNG bytes and hands them to GPUI as
`gpui::Image` (`img(ImageSource::Image(..))`). The shared `IconCache`, its
fingerprinted disk tier and its invalidation are unchanged; both surfaces
read the same cache.

- **Warm icons.** On each 16 ms poll, `PanelSpike::sync_icons` takes rows
  whose icon is already in the memory LRU (`IconCache::png_bytes_cached`).
- **Cache misses load off-thread.** The rest are queued by `IconLoads` and
  resolved by `IconCache::load_batch_off_thread` on GPUI's background
  executor: memory, then disk, then a decode, the same chain as
  `png_bytes`. One batch of at most 32 paths runs at a time. COM is entered
  for the batch and left again, because the executor lends pool threads. A
  path that loads nothing is not asked for again for 5 s. The foreground
  never touches the disk or the shell. Each batch logs
  `[gpui] icon preload: N of M loaded off-thread in ...`.
- **Retention follows the cache.** Any time an entry leaves the LRU
  (eviction, `trim_unused`, `retain_recent` on warm-release, revalidation,
  clear), the LRU bumps a counter, `IconCache::removal_epoch`. When it
  moves, the view drops its images for paths the cache no longer
  `holds` and calls `Image::remove_asset`, so GPUI's decoded copy goes too.
  `holds` does not count as a use, so it never keeps an icon alive.
  The log line is `[gpui] icons released with the cache: N (kept M)`.
- **Clipboard thumbnails.** `OverlayRow.clipboard_thumbnail_png` carries
  the thumbnail's PNG bytes beside the `clipboard_thumbnail` data URI. The
  view builds images from the bytes, keyed by entry id and size, and keeps
  them only for rows on screen.
- **Base64 stays on the page path only.** `data_uri_unsent`, the `icon`
  and `clipboardThumbnail` JSON fields and the `ApplyIcons` push remain for
  the WebView until cutover (#538). Nothing GPUI-side decodes base64.
- **Not ported yet.** `clipboard_full_image` (the expanded clip) has no
  GPUI view to show it, so it still exists only as a data URI. Add raw
  bytes for it when the clipboard view is ported, rather than duplicating
  full-resolution images in every row today.

## Seeing the GPUI window

The panel sets `WDA_EXCLUDEFROMCAPTURE`, so screenshots return whatever is
behind it - the same reason the glass cannot be captured. For UI work on the
GPUI window only, run with `NEX_GPUI_SPIKE_CAPTURE=1`, which skips that call.
Then capture just the window rect (`GetWindowRect` on the `Zed::Window` class)
with `CopyFromScreen` and read the PNG back. This is how the zero-height
`uniform_list` bug was found: the screenshot showed the search field and no
rows, and the pixel count confirmed no text below it.

## Known gaps- IME candidate positioning: `update_ime_position` is a no-op on Windows in
  gpui 0.2.2. Composition text itself is handled (`WM_IME_COMPOSITION`), so this
  needs a patch or a vendored GPUI for the caret-following candidate window.
- Accessibility, text selection across views and rich content came free from
  the web engine and must be rebuilt.
- The search field is a custom element (`ElementInputHandler`); GPUI has no
  text-input widget of its own.
- Glass appearance with GPUI over the presenter is unverified and needs a human.

## Build notes

- The GPUI dependency tree needs `opt-level = 2` on this 7.9 GB machine;
  opt-level 3 OOMs rustc on the `windows` crate
  (`CARGO_PROFILE_RELEASE_OPT_LEVEL=2`).
- CI checks the feature with `cargo check -p nex --features gpui-panel`.

## Cutover

When every view is ported and the parity gates pass, the webview stack
(`wry`, `tao`, WebView2), the embedded HTML assets and the `nexasset` protocol
are removed, and ADR-0001 is superseded by a new ADR.
