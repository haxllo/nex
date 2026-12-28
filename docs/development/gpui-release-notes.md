# Native What's New reader (CIQ-362)

The opt-in GPUI launcher offers What's new in the search row only when the host has a pending **installed** version. It does not infer that state from an available update or open the reader on its own. Fresh installs stay quiet.

The native page reads the same built-in document and optional WebP banner as the WebView, once on first open. It keeps the heading, intro, collapsible sections, inline emphasis/code, and non-interactive markdown link labels. Only the version button asks the host to open the release URL. The scroll area is content-sized up to 470 logical pixels, subject to the existing monitor work-area cap. The Got it footer stays outside that scroll area. In native-only mode this height is applied to the visible launcher's client area, the same HWND that outside-click detection checks. An interactive comparison also recognizes clicks on the visible GPUI reader itself. Passive comparison and the default WebView retain their normal click behavior.

Dismissal reports the exact version only after a visible native frame has drawn the page. A queued open followed by a hide before paint leaves the offer pending; the host rejects an acknowledgement for a different version. Escape, plain Tab, and Got it restore search without hiding the panel. Typing uses the original focused text input; navigation inside the reader cannot submit a hidden search result.

## Windows acceptance

With the launcher stopped, use a separate temporary APPDATA directory in the test shell. Place `{"whats_new_seen":"0.0.0"}` in its `Nex/state.json` using UTF-8 without a BOM. Never edit the real state file. Restore APPDATA after the test.

- [ ] Open compact and expanded search in light and dark: the pending pill appears before pinned apps and does not replace the update action in the WebView.
- [ ] Open the reader: intro and title/version appear before collapsed sections; each drawer toggles independently and the tips are at the bottom. The version button opens this build’s release page.
- [ ] Open from compact search, click blank space near the bottom of the reader, click text, expand two drawers, scroll and drag the scrollbar. The launcher stays visible, including below the original search strip. Click the desktop just outside: the launcher hides. Test an expanded search as well.
- [ ] Try 100%, 125%, and 150% scaling: scroll long content with the wheel, keyboard or thumb. Got it stays visible and the window stays inside the work area.
- [ ] Dismiss with Got it, Escape, Tab, and a printable character (use a fresh test fixture for each). Search retains focus, and typing inserts the first character once. Enter inside the reader never opens a search result.
- [ ] After reading and closing once, restart with that temporary state: the pill is gone. With a different test fixture that was never opened, restarting still offers it.
