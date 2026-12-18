# GPUI Dock Liquid Glass

Select **Liquid Glass**, then open **Settings → Appearance** and enable
**Allow display capture for Dock Glass**. Save and close Settings. This choice
is off by default; it is separate from selecting the material and is not
granted by any old Dock environment variable.

While the Glass Dock is visible, Windows Graphics Capture samples the
display on which the Dock is placed. Nex asks Windows for borderless capture,
disables cursor capture, processes padded Dock/picker crops on the local GPU,
and does not record or send frames. The Dock excludes itself from capture,
and the worker declines overlapping Nex windows unless Windows confirms
their exclusion. Other applications' exclusions and protected content are
honored by Windows. Unsupported capture, privacy or compositor policy falls
back to Acrylic (solid when Windows transparency is unavailable). Turning
the setting off or hiding the Dock stops the session.

The display source survives foreground changes on the same strip. Hovering
a grouped icon for 140 ms opens the picker. Moving off or pressing the icon
cancels the pending hover. Explicit right-click remains immediate. A real
picker resize still requires a newly verified optical frame.

## Verification

- Confirm real bend initially over a maximized generated pattern, then with a
  small source window above the Dock so it does not cover the lens.
- Compare a desktop pattern and overlapping windows, 100%, 125%, and 150%
  scaling, and moving across display geometries where Dock is supported.
- Turn the setting off or switch materials; no new optical frame should
  present, and any visible capture indicator must stop after the window is hidden.
- Verify the Dock, picker gap, taskbar restoration shortcut, and Aero
  transparency behavior still work. Comparison mode retains Explorer and
  is for testing, not required to use Glass.
- A packaged Windows smoke test must report
  `Dock live Glass presented … source=display-backdrop cursor=off`.
  A shader-only fixture or Acrylic is not evidence of live refraction.

This choice only controls the Dock and its picker. Launcher and AppBar live
Glass previews are separate. No release or default capture enablement.
