# Settings

Settings live in `%APPDATA%\Nex\config.toml`. Nex writes the file with comments on
first launch. Most keys also appear in the in-app Settings view, which writes the
same file. On the GPUI migration branch, the Settings window is native; removing
its old WebView page does not change the configuration file or its location.

## Wallpaper

Open **Desktop → Wallpaper** or press **Ctrl+F** and search for
“background”. Choose a JPG, PNG, BMP, MP4 or WebM file. For a web
wallpaper, copy a direct HTTPS media link and select **Paste link**.
Check the file name or host and choose **Apply wallpaper**. This action
is independent of **Save** and **Revert**.

* Windows applies pictures to all displays. Use **Windows Settings**
  for slideshow, positioning and individual monitor backgrounds.
* Nex loops a muted video across the desktop for this session. Playback
  pauses during battery saver or when a foreground app covers the desktop.
  Choose **Stop video** or quit Nex to reveal the Windows background.
  A display layout change or an Explorer restart can end playback.
  If the desktop layout or codec is unavailable, try a picture or an H.264 MP4.
* Links download once after confirmation. Nex accepts direct media up to
  128 MiB with a matching content type. Redirects, sign-in pages and HTML
  are unsupported. Nex keeps up to two downloads of each format in
  `%APPDATA%\Nex\wallpapers`. Keep the active picture in place.

## How changes take effect

| Change | Applied |
|---|---|
| Any key the Settings view edits | Within about a second, without a restart |
| `discovery_roots`, `discovery_exclude_roots`, `show_files`, `show_folders`, `discovery_max_depth`, `file_discovery_backend` | The provider and watchers are rebuilt and the index refreshes |
| `hotkey` | The hotkey is re-registered |
| `index_db_path` | After a restart |

The file is watched, so editing it in a text editor works as well as using the
Settings view. Windows paths need doubled backslashes: `C:\\Users\\you\\Docs`.

The `version` key is the internal schema version. Do not edit it; migrations read
it and a wrong value makes Nex re-run migrations that already happened.

## When a value is wrong

A value Nex does not recognise is not a reason for it to refuse to start. An
unknown choice for one of the listed options (`panel_background`, `view_mode`,
`search_mode_default`, `web_search_provider`) falls back to that option's default,
the rest of the file is read as written, and the substitution is logged in
`%APPDATA%\Nex\logs\nex.log`. This is what happens when a config written by a
newer Nex is opened by an older one.

A file that cannot be read at all - broken TOML, a value of the wrong type, a
setting outside its allowed range - is moved aside to `config.toml.invalid`, and
Nex restores your most recent backup (`config.backup-<time>.toml`) over
`config.toml`. If no backup can be read either, it starts with default settings.

Either way the panel says so the next time you open it, and the log names the file
that was kept. Repair the quarantined file and copy it back over `config.toml` to
recover the rest.

## Starter

These are the keys people change first.

| Key | Default | Meaning |
|---|---|---|
| `hotkey` | `"Win"` | The global shortcut. `"Win"` alone is safe; `Alt+Tab` and `Ctrl+Esc` are not. |
| `launch_at_startup` | `true` | Start in the background when you sign in |
| `max_results` | `20` | Rows shown per query, 5 to 100 |
| `show_files` | `true` | Include files in results |
| `show_folders` | `true` | Include folders in results |
| `panel_background` | `"glass"` | `glass`, `acrylic`, `black`, or `white`. `glass` uses the capture-free fallback described below unless live refraction is explicitly enabled; `acrylic` requests frosted Windows compositor material across Nex without screen capture; `black` and `white` are opaque. |
| `view_mode` | `"compact"` | `compact` is a bare search field until you type; `expanded` shows the idle app list |
| `grid_view` | `false` | Tiles for applications when on. Files, folders, and actions always stay as rows. |
| `bar_enabled` | `false` | **AppBar** reserves the top edge for the Nex menu, Search, clock and system controls. Maximised windows stop below it. Fullscreen apps temporarily get the edge back. |
| `dock_enabled` | `false` | **Dock** shows running apps and keeps the Windows taskbar hidden while Nex runs, including during search, auto-hide and fullscreen. Requires one display. AppBar is optional. A separate pill to the right of the Dock has two buttons: the network and sound glyphs open quick settings, and the date/time column opens Calendar directly. Quick settings covers Wi-Fi (scan and join saved or open networks; secured unknown networks open Windows), Bluetooth, sound output and mixer, brightness/display, Windows quick actions, the Calendar page, and the Nex menu. Calendar and Nex-menu buttons also live in the quick panel footer. |
| `dock_auto_hide` | `false` | **Auto-hide Dock** reveals the dock at the bottom edge. It stays visible while you use its window list. Nex remembers this preference when Dock is off. |
| `launcher_glass_display_capture` | `false` | Allow local display capture while the Glass Launcher is visible. |
| `dock_glass_display_capture` | `false` | Allow local display capture for the Glass Dock and its picker. |
| `appbar_glass_display_capture` | `false` | Allow whole-display capture for open Glass dropdowns. Takes priority over AppBar window capture. |
| `appbar_glass_window_capture` | `false` | Allow capture of the previously focused app window while a Glass dropdown is open. |
| `game_mode_enabled` | `false` | Suppress the hotkey while a fullscreen game has focus |

In **Settings → Desktop**, choose AppBar and Dock independently,
then select **Save changes**. Neither needs a restart. The Dock hint reports
when Windows still has the taskbar, for example while waiting for the dock
or when a second display is connected.

In **Quick settings**, use the arrow on **Sound** to choose playback,
adjust microphone gain or mute the microphone. The mixer arrow beside
the volume slider shows individual apps. Changing a level leaves mute
unchanged. **Notifications** opens Windows notification settings.

The **Wi-Fi** list shows signal strength and the action for each network.
Use **Available networks in Windows** for a password prompt, multiple
adapters, or a list Windows has not shared with Nex. Open networks do
not create a new saved profile. **Bluetooth → Devices** opens Windows
for pairing and managing devices.

Turn **Dock** off in Settings to bring the Windows taskbar back. If
Settings is not accessible, **Ctrl+Alt+Shift+F11** turns Dock off and
restores the taskbar even while Dock is hidden or Search is open. The
WebView Dock also offers **Restore Windows taskbar**; the native Dock
has no separate Restore button. Quitting Nex restores the previous
Windows auto-hide preference without forgetting your Dock choice.

Nex checks the shortcut before hiding anything. If another app owns it,
or a second display is connected, Windows keeps its taskbar. The native
preview also waits for the Dock to draw and respond before hiding the
taskbar. Loss of that Dock or its recovery route restores the taskbar.
Once replacement is active, **Auto-hide Dock** only changes when Nex Dock
is visible; revealing it at the edge does not bring back the Windows taskbar.

Hold **Alt** and press **Tab** to preview the next window in the native Dock.
Use **Shift+Tab** while holding Alt to go back, release Alt to switch, or press
**Esc** to cancel. With auto-hide, hold Alt to reveal the Dock first. If the
Dock is off, not ready, or has fewer than two windows, Windows handles the
whole shortcut. The preview uses Windows compositor thumbnails, not display
capture; a protected window may show only its title.

In GPUI builds the native Dock stays active when you switch between Black,
White, Acrylic and Liquid Glass. Changing the theme does not hand the
taskbar back to Windows.

In Settings → Appearance → **Shell material**, choose **Acrylic**.
Settings previews the choice locally; **Save** applies it to the launcher
(including All Apps, Clipboard, Media and Power), Dock and window list,
AppBar and its menus, and the indexing notice. Blur follows each rounded
surface, including the smaller compact launcher, and does not fill the Dock's
popup gap. Nex does not add a fixed color wash. Windows controls backdrop
availability and the inherent tone of the Settings material.
On unsupported systems, with transparency disabled or with High Contrast,
Nex uses a readable solid background instead. System dialogs and the
Windows tray menu follow Windows. No screen-capture permission is needed.

For **Liquid Glass**, choose **Settings → Appearance**. Under **Live refraction**,
enable each surface you want and select **Save**. The Launcher and Dock can
each capture their entire display. AppBar dropdowns have two options.

- **Allow window capture for AppBar Glass** samples the previous app window
  when it covers the menu and passes the source checks.
- **Allow display capture for AppBar Glass** samples the whole monitor while
  a dropdown is open. Choose this to refract wallpaper or several windows.
  If both switches are on, display capture takes priority.
Windows may ask to hide the capture border. If you decline or Windows
requires the border, it can remain visible while Glass is active. Turn off
display capture for Launcher, Dock and AppBar to stop monitor capture.
Nex processes the frames locally and
does not save or send them. These choices persist when switching materials.
Without permission or a usable source,
the Launcher (including All Apps), Dock and AppBar menus use native Acrylic
when available, or solid backgrounds when Windows cannot provide Acrylic. The
AppBar strip uses capture-free wallpaper translucency when available. Settings
does not use live refraction. For source scopes and synthetic test steps, see
the [native Glass preview guide](../development/gpui-shell-glass.md).

The old **Hide Windows taskbar** switch is no longer needed. Previously
active legacy replacement settings are recognised only in compatible
launch modes. A saved but inactive legacy preference does not opt you in
to Dock simply because you turn on AppBar.

A dock badge shows the number of windows in that app's group. The badge uses
matching foreground and background colors so its count remains readable in
both light and dark appearances.

Top bar diagnostics describe page and action events without logging the bar's status payload, network names, or launch paths.

## What is indexed

| Key | Default | Meaning |
|---|---|---|
| `discovery_roots` | Your user profile | Folders scanned for files and folders |
| `discovery_exclude_roots` | `AppData\Local\Temp`, `AppData\Local\Microsoft\Windows\INetCache` | Folders never scanned |
| `discovery_max_depth` | `0` | Folder depth below each root, 0 meaning unlimited, 256 maximum |
| `file_discovery_backend` | `"auto"` | `auto` uses the NTFS master file table and falls back to walking directories where it cannot. `walkdir` always walks directories — the escape hatch if the master file table path misbehaves. |
| `index_max_items_per_query_seed` | `5000` | Candidates pulled from the full-text index per file query, 250 to 200000 |

Beyond `discovery_exclude_roots`, Nex always skips common noise: `Windows`,
`Program Files`, `AppData`, `node_modules`, `.git`, `__pycache__`. Those built-in
exclusions affect file and folder indexing only, never application discovery.

The old `everything` backend value still loads and is treated as `auto`. The
Everything SDK backend no longer exists.

## Search behaviour

| Key | Default | Meaning |
|---|---|---|
| `search_mode_default` | `"all"` | `all`, `apps`, `files`, `folders`, `actions`, or `clipboard` |
| `search_dsl_enabled` | `true` | Enables `@`, `>`, `ext:`, `modified:`, `AND`, `OR`, `NOT`, and `-term` |
| `uninstall_actions_enabled` | `true` | Offer uninstall actions in command mode |
| `open_url_in_default_browser` | `true` | Treat a bare domain as a link |
| `url_tlds` | `com`, `net`, `org`, `io`, and 29 more | Which endings make a typed word a domain |
| `create_actions_enabled` | `true` | Offer to create a file or folder when nothing matches |
| `create_file_extensions` | `txt`, `md`, `py`, `ps1`, `bat`, `cmd`, `js`, `ts`, `json`, `yaml`, `yml`, `toml`, `ini`, `cfg`, `log`, `csv`, `html`, `css` | Extensions the create row offers |
| `default_create_dir` | Empty | Where created files go. Empty means your Desktop. |
| `web_search_provider` | `"google"` | `google`, `duckduckgo`, `bing`, `brave`, `startpage`, `ecosia`, `yahoo`, or `custom` |
| `web_search_custom_template` | Empty | Used only with `custom`. Must contain `{query}`. |

[search-syntax.md](search-syntax.md) covers the operators themselves.

## Clipboard

| Key | Default | Meaning |
|---|---|---|
| `clipboard_enabled` | `true` | Record clipboard history |
| `clipboard_retention_minutes` | `480` | How long entries are kept, 5 to 43200 |
| `clipboard_exclude_sensitive_patterns` | `password`, `passcode`, `otp`, `token`, `secret`, `apikey`, `api_key` | Substrings that stop an entry being recorded |

History is local. Nothing is sent anywhere. Copying an item from Nex’s
clipboard history restores it for pasting without adding it to history again.

## Appearance and performance

| Key | Default | Meaning |
|---|---|---|
| `idle_cache_trim_ms` | `900` | Delay after hiding before the icon cache is trimmed, 100 to 10000 |
| `active_memory_target_mb` | `72` | Sizes the icon cache, 20 to 512 |
| `ui_warm_release_ms` | `5000` | Delay before the icon cache is cleared, 500 to 600000. The web view stays warm regardless. |

Hiding the panel never tears down the web view, which is what makes the next
press instant. Only the icon cache is released.

## Quick Launch

Quick Launch is the idle app list.

| Key | Default | Meaning |
|---|---|---|
| `quick_launch.max_items` | `6` | Slots to fill, 3 to 12. Pinned items always show, even past this number. |
| `quick_launch.pinned` | Empty | Apps pinned to the front, in this order. Paths survive renames better than titles. |
| `quick_launch.auto_fill` | `true` | Fill unused slots from what you open most |

Compact view mode hides Quick Launch entirely.

## Web bookmarks

`web_bookmarks` is a list of `{ title, url, icon_path }`. Each entry becomes a row
that opens in your browser, with the site's favicon as its icon. Additions made
in the panel write back to this list.

## Plugins

| Key | Default | Meaning |
|---|---|---|
| `plugins_enabled` | `true` | Load plugins from `plugin_paths` |
| `plugins_safe_mode` | `true` | Keep plugin command execution disabled |
| `plugin_paths` | `%APPDATA%\Nex\plugins` | Where to look |

The plugin SDK is a preview. Leave safe mode on unless you wrote the plugin.

## Keys you probably should not touch

| Key | Default | Why |
|---|---|---|
| `index_db_path` | `%APPDATA%\Nex\index.sqlite3` | Changing it needs a restart and loses the current index |
| `version` | `27` | Read by migrations |

## Next

- [search-syntax.md](search-syntax.md) for the query operators
- [troubleshooting.md](troubleshooting.md) when a setting does not seem to take
- [../development/configuration.md](../development/configuration.md) for how
  migrations and live reload work internally

### Native Settings navigation

Use the sidebar or Ctrl+1 through Ctrl+5 to switch between Desktop,
Appearance, Launcher, Search and Folders. Narrow windows move navigation
to the top. A dot beside a category marks pending changes. Save and Revert
appear when you have edits to review.
The Desktop illustration shows the proposed AppBar and Dock layout, not the
current state of the Windows taskbar. It disappears in smaller windows.

Press **Ctrl+F** or select **Find a setting** to search across categories.
Try `theme`, `taskbar`, `hotkey` or `indexed folders`. Use the arrow keys
or Tab to choose a result, then press Enter to jump to the control. This
leaves your choices unchanged. Escape returns to the previous page and
scroll position. The search runs locally and excludes your folder paths.

Choose a material in Appearance and a starting layout in Launcher. Tab moves
between controls. The left and right arrow keys move between choices in a
group. Save (Ctrl+S) applies changes across all tabs. Revert discards the
draft. When you close Settings with unsaved edits, you can keep editing,
discard them or save and close.

Settings and the other native Nex views use bundled DM Sans. Nex does not
install the font system-wide.
