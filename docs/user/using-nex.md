# Using Nex

Press **Win**. The panel drops in under your cursor. Type. Press **Enter**.

That is the whole loop. Everything below is optional.

## The panel

The panel opens centred on the monitor that holds the cursor, in the upper third
of the screen. It sizes itself to its contents: a bare search field while you
type, a list of rows when there are results, and a grid when Grid view is on.

The default appearance is glass: what is behind the panel shows through, bent and
brightened at the edges. If Windows transparency is off, or the graphics path
cannot start, Nex falls back to an opaque surface and looks the same as it did
before the glass material existed.

Closing the panel does not shut Nex down. The web view stays resident so that the
next press is a show rather than a cold start.

## All apps

Choose **All apps** on the dock, in the Nex menu on the top bar, or from
the tray icon. Nex opens an app-only grid without changing your usual list or
grid preference. The optional native dock comparison still uses the menu
entry rather than a button on its own strip.

Pinned apps come first, followed by up to eight recently launched apps.
The other apps appear under their initials. An app appears only once. Type
part of a name to filter the entire index, including other pages. Use the
arrow keys to move between tiles, **Page Up** or **Page Down** to change
pages, and **Enter** or a click to launch. Clear the search to browse
again or press **Escape** to dismiss.

## Keyboard

These work whenever the search field has focus.

| Key | Effect |
|---|---|
| Type | Search |
| `Down`, `Ctrl+J` | Select the next result |
| `Up`, `Ctrl+K` | Select the previous result |
| `Left`, `Right` | Move within a row in Grid view |
| `Ctrl+Home`, `Ctrl+End` | Select the first or last result |
| `Enter` | Open the selected result |
| `Tab` | Open the assistant, then the media view, then back to the search field |
| `Escape` | Close the open view, or hide the panel |
| `@` or `>` | Enter command mode |
| `Backspace` on an empty box in command mode | Leave command mode |

The assistant and the media view are a single cycle. The first `Tab` opens the
assistant. If something is playing, the next `Tab` shows the media view and the
one after that returns to the search field. `Escape` closes either view without
hiding the panel.

In the media view, `Space` plays or pauses, `Left` and `Right` skip tracks, and
`Up` and `Down` change the volume in steps of five. Typing any character returns
to search with that character in the box.

## Results

Each row shows an icon, a title, and a subtitle. Applications appear first, then
files and folders, then actions. Grid view arranges applications as tiles; files,
folders, and actions always stay as rows.

A row whose program has been uninstalled since the list was built says so ("Spotify
is no longer installed") rather than opening something else, and disappears on the
next app pass.

Right-click any row for its actions:

| Action | Available for |
|---|---|
| Open | Everything |
| Run as administrator | Applications and files |
| Open file location | Files and folders |
| Copy path | Files, folders, and applications |
| Pin to Quick Launch | Applications |
| Uninstall | Installed applications |

Pinned applications appear in Quick Launch, the idle list, in the order you
pinned them. Unpinning removes the row. A pinned path that no longer exists is
hidden rather than shown broken, but the pin itself stays in your config, so a
program on a drive you reconnect comes back without pinning it again.

## Quick Launch

When the panel opens with an empty search box it shows Quick Launch: a short list
of applications. Pinned items come first and always show. Remaining slots fill
from what you open most, up to the configured limit.

In Compact view mode the idle list is hidden and the panel is a bare search field
until you type.

## The assistant

Press `Tab` from an empty search box. Ask for something in plain words. The
assistant can find files, read and write them, move and delete them, and run a
shell command, but each write or launch is shown as a card you have to approve.

[assistant.md](assistant.md) covers what it can do and what it will refuse.

## Media

If something is playing, the media view shows the current track and the
transport. It works with any app that reports to the Windows media session, which
includes most browsers, Spotify, and the Windows apps.

## Searching more precisely

A plain query matches everything. Prefixes narrow it:

| Type | Scope |
|---|---|
| `@apps`, `@files`, `@folders` | One kind of result |
| `@clip` | Clipboard history |
| `@actions` | Actions and web searches |
| `>` | Command mode: web searches and actions |

Filters and boolean operators are covered in [search-syntax.md](search-syntax.md).

## Game Mode

With Game Mode on, the hotkey is suppressed while a fullscreen game has focus, so
a stray Win press does not pull you out of the game. The tray tooltip reads
`Nex (Game Mode)` while it is engaged.

## Tray icon

Left-clicking the tray icon opens the panel, which is the same as pressing the
hotkey. Right-clicking it opens this menu, in this order:

| Item | What it does |
|---|---|
| **Open Nex** | Opens the panel |
| **Settings** | Opens the Settings window |
| **Check for Updates** | Looks for a newer release and offers it |
| **Game Mode: On / Off** | Toggles the setting that keeps a stray Win press from pulling you out of a game; the tick shows the state and the label spells it out |
| **Lock screen** | Locks Windows |
| **Sleep PC** | Puts the PC to sleep |
| **Shut down PC** | Asks for confirmation, then shuts Windows down |
| **Restart PC** | Asks for confirmation, then restarts Windows |
| **Sign out** | Signs out of Windows, ending the session and with it Nex |
| **Quit** | Stops Nex for this session only |

The items that end the session say **PC**, because "Restart" beside an app's own
icon is easy to read as "restart Nex". Nothing in the tray restarts Nex itself;
to do that, quit it and start it again, or use the `--restart` command line.

The tooltip reports `Nex (hotkey issue)` when the elevated helper is not running,
which is the usual reason a hotkey stops working over elevated windows, and
`Nex (Game Mode)` while game mode is on.

Settings also open from the gear button in the panel footer.

## What's New

After an update, a small pill appears in the panel offering the release notes. It
opens once per version. A fresh install records the current version silently and
does not show it. The same page is always available from Settings.

## Next

- [search-syntax.md](search-syntax.md) for operators and filters
- [assistant.md](assistant.md) for the assistant and its approval cards
- [settings.md](settings.md) for every setting

### Closing a result menu

Click outside a search-result context menu to close it. The same click still
reaches the control or result you selected. Escape closes only the menu.

## Native interface feedback

Search-result bookmarks show a pending change immediately and return to the
previous state if saving fails. The pinned strip shows the saved configuration.
Power and indexing respect Windows Animation effects; turning effects off
keeps the indexing indicator still without hiding the item count or timer.

Command mode crossfades the search icon and the @ badge without moving the
query. Slow searches show a small progress hint; typing is never delayed.
The AppBar's date and time use one text style and the Windows regional format.
If the Dock loses its presentation, Windows gets the taskbar back. Nex retries
when the desktop is ready, and hides the taskbar again only after a new Dock
frame is verified and the emergency restore route is available.
