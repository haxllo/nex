# Settings

Settings live in `%APPDATA%\Nex\config.toml`. Nex writes the file with comments on
first launch. Most keys also appear in the in-app Settings view, which writes the
same file.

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
| `panel_background` | `"glass"` | `glass`, `acrylic`, `black`, or `white`. `glass` refracts the desktop behind the panel and bends at its edges; `acrylic` frosts the same backdrop with no lens — a tinted, evenly blurred sheet; `black` and `white` are opaque. |
| `view_mode` | `"compact"` | `compact` is a bare search field until you type; `expanded` shows the idle app list |
| `grid_view` | `false` | Tiles for applications when on. Files, folders, and actions always stay as rows. |
| `game_mode_enabled` | `false` | Suppress the hotkey while a fullscreen game has focus |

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

History is local. Nothing is sent anywhere.

## Appearance and performance

| Key | Default | Meaning |
|---|---|---|
| `idle_cache_trim_ms` | `900` | Delay after hiding before the icon cache is trimmed, 100 to 10000 |
| `active_memory_target_mb` | `72` | Sizes the icon cache, 20 to 512 |
| `ui_warm_release_ms` | `5000` | Delay before the icon cache is cleared, 500 to 600000. The web view stays warm regardless. |

Hiding the panel never tears down the web view, which is what makes the next
press instant. Only the icon cache is released.

## Voice

Voice control is off until you switch it on, and it lives in the `[voice]` section.

| Key | What it does |
|---|---|
| `enabled` | Turns voice on. Off by default. |
| `listen_on_show` | Opens the microphone every time the panel appears, so pressing the hotkey and talking is enough. Off by default: an app that listens the moment it opens has to be a choice. |
| `model` | A Gemini Live model name. `gemini-live-2.5-flash-native-audio` is the cheapest; `gemini-3.8-live` is the best and what the Settings page offers. |
| `voice` | Which voice speaks: Charon, Puck, Kore, Fenrir or Aoede. |
| `api_key` | Your Gemini API key. The environment variable `NEX_VOICE_API_KEY` is read first, so a key does not have to live in the file. |
| `input_device` | Part of the microphone's name, matched case-insensitively. Empty means the system default. |
| `output_device` | Same, for the speaker. |
| `idle_close_secs` | How long an unused session is held open before it is closed. A Live session is metered and capped at about ten minutes, so this is a cost control, not a nicety. `0` disables it. |

Settings → **Voice** edits all of these, and offers the machine's own devices as
suggestions for the microphone and speaker, so a device name does not have to be
spelled correctly by hand. Picking one pins it; leaving the field empty follows
the system default, which is what to leave it at unless a virtual cable like
VB-Audio has become the default - that device carries silence, and Nex listening
to it looks exactly like a broken model. The log warns when the chosen
microphone looks virtual. The API key is never sent back to the
page: the field shows whether one is stored and an empty field means "keep the
one you have", so saving other settings cannot erase it.

Voice closes the microphone when the panel hides. Pressing the hotkey and
speaking straight away is the normal way to use it; leaving the microphone open
behind a closed window is not something this app does.

If it hears nothing, run `NexUIProcess.exe --voice-check`. It prints every input
and output device, opens the microphone for three seconds and reports the level
it measured, then plays a tone. That separates a muted or wrong device from a
model problem in one command. `--voice-say="say something"` then proves the
speaker end without a microphone at all.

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
