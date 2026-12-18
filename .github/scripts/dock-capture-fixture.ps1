param([Parameter(Mandatory)][string]$ReadyFile, [switch]$Maximized, [switch]$LeaveDockClear)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$form = New-Object System.Windows.Forms.Form
$form.Text = 'Nex synthetic capture fixture'
$form.StartPosition = 'CenterScreen'
$form.Width = 640
$form.Height = 360
$form.TopMost = !$Maximized
if ($Maximized) { $form.WindowState = 'Maximized' }
if ($LeaveDockClear) {
    $work = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $form.StartPosition = 'Manual'
    $form.Location = [System.Drawing.Point]::new($work.Left + 20, $work.Top + 20)
    $form.Height = [Math]::Min(360, [int]($work.Height / 2))
}
$form.Add_Paint({
    param($sender, $e)
    $e.Graphics.Clear([System.Drawing.Color]::DodgerBlue)
    $e.Graphics.FillEllipse([System.Drawing.Brushes]::Orange, 100, 12, 260, 380)
    $e.Graphics.DrawLine([System.Drawing.Pens]::White, 20, 280, 600, 180)
})
$form.Add_Shown({
    $form.Refresh()
    [System.IO.File]::WriteAllText("$ReadyFile.pending", "$PID $($form.Handle.ToInt64())")
    [System.IO.File]::Move("$ReadyFile.pending", $ReadyFile)
})
[System.Windows.Forms.Application]::Run($form)
