# Search result actions (CIQ-362)

Right-click an app, file, folder or website in the list or grid. Opening the menu does not activate the row. Both panels ask the host which actions belong to it:

| Result | Available actions |
| --- | --- |
| App | Open, Pin/Unpin when the pin has a stable identity, Uninstall through the existing confirmation only for a uniquely verified removable Win32 installation. Filesystem-backed apps also offer Run as administrator, Open file location and Copy path. |
| File or folder | Open; Open file location and Copy path when there is a filesystem target. |
| Website | Open and, when there is a canonical pin target, Pin/Unpin. |

The menu captures the painted row index, row revision and query. It never uses the last hovered or keyboard-selected row as an action target. The runtime compares all three against the visible host snapshot, checks query ownership and rechecks the verb against the row kind. Only then does it resolve a canonical path or URL. A new query or reordered result list invalidates a pending menu action, even if the new item occupies the same row or the user retypes the old query. Publisher labels and renderer-supplied paths are not launch authority.

The native popup keeps the search field focused. Up and Down select an action, Enter activates the selected action, and Escape dismisses the menu without closing the launcher. Outside clicks dismiss without activating the row underneath. Menus clamp to the panel, scrolling when necessary. This slice does not add actions to clipboard bento, media, or chat.

### Desktop removal and Store management

A desktop app's name alone is not a removal capability. The background snapshot receiver resolves the actual executable behind a shortcut or AppsFolder item. It can match a unique Windows uninstall record by executable and product identity, by a product-specific installation directory, by a registered self-uninstaller, or by exact Shell/installer metadata. This includes per-user and versioned installs such as Squirrel's Update.exe. Windows may spell the same local path with an 8.3 alias or its full name. Compare the full spelling for both shortcut targets and registry evidence, while rejecting device paths, network paths and unresolved aliases. A publisher or partial name match never substitutes for ownership. Windows system binaries, protected records, ambiguous installs and unrelated portable copies are excluded. Choosing Uninstall and accepting the subsequent confirmation each recheck the installation and registry token. Uninstall commands come only from Windows registration, never a launcher-supplied command.

Store rows can instead offer **Manage in Windows Settings**. A cached, bounded, current-user Windows inventory must identify the exact Start app ID, installed package version and family, explicitly report the package removable, and rule out framework/resource-only packages. The inventory runs off the render and index-sync threads. Selecting Manage verifies it anew and opens only [that package’s Settings page](https://learn.microsoft.com/windows/apps/develop/launch/launch-settings#apps); Nex never removes a package. Unsupported hosts and failed or timed-out verification fail closed.

An already-visible WebView list receives capability-only updates when background results arrive. An open menu never moves a new command under the pointer; reopen that menu to see its updated choices. Neither renderer needs a new search or launcher restart.
