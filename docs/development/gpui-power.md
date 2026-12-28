# Native launcher Power menu (CIQ-362)

With Compact View **off**, the GPUI-only launcher shows Power options at
the right of the search field. Alt+P also opens it. The five actions use the
same labels, colors and glyphs as WebView. The search and results are hidden
without erasing the query or moving its selection. Back or Escape goes up one
level. Arrow keys or Tab move within the menu; Enter/Space activates the
highlighted tile. A confirmation starts on **Cancel**. Windows reduced-motion
settings disable the tile entrance animation.

The runtime accepts a typed intent against the specific visible show and
painted menu revision. Selecting Restart, Shut down or Log out only presents
a confirmation; only a fresh accept for that same confirmation can produce
the corresponding typed command. Lock and Sleep remain one-step actions.
Stale clicks, double-clicks, held activation keys and requests from a hidden
or compact launcher cannot confirm an action. On a valid action the host
hides the launcher before invoking the existing command executor. The
WebView menu also confirms Log out instead of immediately ending a session.

The menu and confirmation measure 157 and 189 logical pixels respectively in
the WebView reference. While either is open, the window uses its corresponding
height through the same native window owner as Now Playing and What’s New,
subject to the monitor work-area limit. On return, the launcher measures its
current search layout rather than replaying a saved height. The Tao coordinator
never resizes for a native Power transition.

Safe Windows review (no actual power operation is needed):

- [ ] With Compact View off, open Power from the bar and with Alt+P. Expect
  Back, Lock, Log out, Sleep, Restart and Shut down. Do not activate Lock or Sleep.
- [ ] Select Restart, Shut down and Log out separately. Each shows the named
  confirmation. Press Escape or choose Cancel; no action should be submitted.
- [ ] With a search already entered, leave Power using Back. The query,
  selection and search height should return. Hide/reopen from a confirmation;
  the ordinary launcher should appear without a stale confirmation.
- [ ] With Compact View on, Power should stay hidden both before and after typing.
- [ ] Compare light/dark and 100%, 125% and 150% scale: the tiles and labels
  should remain centered, unclipped and consistent with the WebView.

Related: CIQ-269 tracks sign-out confirmation for both the launcher and tray.
This change updates the launcher only.
