# GPUI Now Playing and media session switching

The opt-in interactive launcher consumes the same Windows media session snapshot as the WebView. Plain Tab accepts a command completion first. With no completion and a fresh playing or paused session, Tab opens Now Playing. With no session it leaves Tab alone. Native chat is not part of this slice: the WebView's Search → Chat → Media cycle is unchanged.

The 186-DIP player preserves the 148-DIP record and top-right source dots (6 DIP on 12-DIP centers) from `#media-view`. Dots represent distinct source apps rather than individual browser tabs. The selected dot follows its source key, not its position. Artwork is center-cropped; missing artwork falls back to the track's first letter. While playing, the record sheen and equalizer animate; unlike the WebView's composited CSS transform the raster cover label is stationary. Reduced motion disables the decorative animation. No glass or acrylic changes.

Media enumeration, thumbnail decoding from data URIs, and transport operations stay off the UI thread. An eight-entry FIFO preserves press order without spawning a worker per action; when a source hangs, excess repeat events are discarded. The worker repicks the live SMTC session and checks its identity (including ID-less sources) before applying a command. A queued seek also revalidates the track title, artist, and album, so an intervening Next cannot seek a new track by mistake. Volume and mute affect Windows' **output device**, not the selected app.

Windows window placement runs after the GPUI entity update returns. Win32 delivers resize messages synchronously; keeping placement outside the update allows GPUI to resize its viewport and redraw search or Now Playing at the new client height.

## Windows checklist

Start a fresh process from this branch in PowerShell, with any already running Nex instance shut down:

```powershell
$env:CARGO_TARGET_DIR = 'G:\nex-target'
$env:CARGO_BUILD_JOBS = '1'
$env:NEX_GPUI_SPIKE_ONLY = '1'
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
& 'G:\nex-target\release\NexUIProcess.exe' --foreground
```

- [ ] Start in compact mode and type a known app name without clicking. Expected: the window grows and paints the tabs, result rows and footer, not just the search strip. Clear the query and repeat.
- [ ] With no media and no command completion, press Tab. Expected: no empty player. With a matching command completion present, Tab accepts it instead of entering media.
- [ ] Play in one app, show the launcher, press Tab. Expected: title/artist, sleeve or initial, play state, timeline and transport are visible; there are no source dots and no see-through strip beneath the text. Press Tab to return to search, then open the player again. Hide and reopen: search regains focus.
- [ ] Start a second player (for example a browser and Spotify). Open Now Playing; press each dot and quickly switch back. Expected: dots never reorder; active dot, title, artwork and controls end on the last selection. Close that player: a remaining source is selected, or the launcher returns to search if none remain.
- [ ] On a playlist, try Space/Left/Right, then quickly press Next, Play/Pause and Previous. Expected: playback changes in press order, on the selected player only. Seeking never moves a different track after a source switch. Live or nonseekable content has no draggable seek knob.
- [ ] Try dragging both rails and releasing outside them. Expected: seek or volume commits the final clamped value; volume arrows step by five percentage points; mute toggles the device endpoint. With a missing output endpoint the volume controls disappear.
- [ ] Press Tab/Escape inside Now Playing. Expected: return to the original search, without hiding the launcher. Type or paste instead: the committed text reaches the search field; IME composition is not intercepted as a transport shortcut.
- [ ] At 100%, 125% and 150% scale, in dark and light modes, compare artwork, dot spacing, controls, footer clearance and tooltip hit targets to the WebView. Toggle Windows animation effects off; playback still updates, without decorative motion.
