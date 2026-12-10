# Search result actions (CIQ-362)

Right-click an app, file, folder or website in the list or grid. Opening the menu does not activate the row. Both panels ask the host which actions belong to it:

| Result | Available actions |
| --- | --- |
| App | Open, Pin/Unpin when the pin has a stable identity, Uninstall through the existing confirmation. Filesystem-backed apps also offer Run as administrator, Open file location and Copy path. |
| File or folder | Open; Open file location and Copy path when there is a filesystem target. |
| Website | Open and, when there is a canonical pin target, Pin/Unpin. |

The menu captures the painted row index, row revision and query. It never uses the last hovered or keyboard-selected row as an action target. The runtime compares all three against the visible host snapshot, checks query ownership and rechecks the verb against the row kind. Only then does it resolve a canonical path or URL. A new query or reordered result list invalidates a pending menu action, even if the new item occupies the same row or the user retypes the old query. Publisher labels and renderer-supplied paths are not launch authority.

The native popup keeps the search field focused. Up and Down select an action, Enter activates the selected action, and Escape dismisses the menu without closing the launcher. Outside clicks dismiss without activating the row underneath. Menus clamp to the panel, scrolling when necessary. This slice does not add actions to clipboard bento, media, or chat.
