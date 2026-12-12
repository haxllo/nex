# Voluntary, non-topmost moving target for visual testing. No capture, global
# hooks, settings changes or reads of other applications. Starts at the display
# edge (not the work area) so the pattern really runs behind the reservation.
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$form = New-Object Windows.Forms.Form
$form.Text = 'Nex AppBar material test - Escape to close'
$form.FormBorderStyle = 'None'
$form.StartPosition = 'Manual'
$form.KeyPreview = $true
$screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
$form.SetBounds($screen.Left, $screen.Top, $screen.Width, 150)
$form.BackColor = [Drawing.Color]::FromArgb(22, 28, 36)
$ink = [Drawing.Pen]::new([Drawing.Color]::FromArgb(180, 222, 235), 10)
$clock = [Diagnostics.Stopwatch]::StartNew()
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 33
$form.Add_Paint({
    param($sender, $e)
    $phase = [int](($clock.ElapsedMilliseconds / 20) % 64)
    for ($x = -180 + $phase; $x -lt $form.Width + 80; $x += 64) {
        $e.Graphics.DrawLine($ink, $x, 0, $x + 150, 150)
    }
    $e.Graphics.FillRectangle([Drawing.Brushes]::Black, 12, 96, 260, 33)
    $e.Graphics.DrawString('Moving backdrop | Esc to close', $form.Font, [Drawing.Brushes]::White, 24, 105)
})
$timer.Add_Tick({ $form.Invalidate() })
$form.Add_KeyDown({ param($sender, $e) if ($e.KeyCode -eq 'Escape') { $form.Close() } })
try {
    $timer.Start()
    [Windows.Forms.Application]::Run($form)
} finally {
    $timer.Dispose()
    $ink.Dispose()
    $form.Dispose()
}
