# SPDX-License-Identifier: MPL-2.0

param(
    [Parameter(Mandatory)][string]$Manifest,
    [switch]$SmokeTest,
    [string]$Screenshot
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, System.Windows.Forms.DataVisualization
[Windows.Forms.Application]::EnableVisualStyles()

$background = [Drawing.ColorTranslator]::FromHtml('#0F172A')
$surface = [Drawing.ColorTranslator]::FromHtml('#1E293B')
$primary = [Drawing.ColorTranslator]::FromHtml('#F1F5F9')
$secondary = [Drawing.ColorTranslator]::FromHtml('#94A3B8')
$uploadColor = [Drawing.ColorTranslator]::FromHtml('#38BDF8')
$readbackColor = [Drawing.ColorTranslator]::FromHtml('#4ADE80')
$coherencyColor = [Drawing.ColorTranslator]::FromHtml('#A78BFA')
$errorColor = [Drawing.ColorTranslator]::FromHtml('#F87171')

$form = New-Object Windows.Forms.Form
$form.Text = 'VUMA Monitor'
$form.ClientSize = [Drawing.Size]::new(920, 660)
$form.MinimumSize = [Drawing.Size]::new(760, 630)
$form.StartPosition = 'CenterScreen'
$form.AutoScaleMode = 'Dpi'
$form.BackColor = $background
$form.ForeColor = $primary
$form.Font = [Drawing.Font]::new('Segoe UI', 10)

$layout = New-Object Windows.Forms.TableLayoutPanel
$layout.Dock = 'Fill'
$layout.Padding = [Windows.Forms.Padding]::new(24)
$layout.ColumnCount = 1
$layout.RowCount = 5
foreach ($height in 90, 46, 0, 142, 30) {
    $style = if ($height) { [Windows.Forms.RowStyle]::new('Absolute', $height) } else { [Windows.Forms.RowStyle]::new('Percent', 100) }
    [void]$layout.RowStyles.Add($style)
}
$form.Controls.Add($layout)

$header = New-Object Windows.Forms.Panel
$header.Dock = 'Fill'
$layout.Controls.Add($header, 0, 0)
function New-MonitorLabel($text, $color, $size, $weight) {
    $label = New-Object Windows.Forms.Label
    $label.Text = $text
    $label.ForeColor = $color
    $label.Font = [Drawing.Font]::new('Segoe UI', [single]$size, [Drawing.FontStyle]$weight)
    $label.AutoSize = $true
    return $label
}
$title = New-MonitorLabel 'VUMA Monitor' $primary 26 Bold
$title.Location = [Drawing.Point]::new(0, 0)
$header.Controls.Add($title)
$subtitle = New-MonitorLabel 'CPU-only simulation  /  Synthetic buffer coherency' $secondary 11 Regular
$subtitle.Location = [Drawing.Point]::new(3, 54)
$header.Controls.Add($subtitle)

$toolbar = New-Object Windows.Forms.Panel
$toolbar.Dock = 'Fill'
$layout.Controls.Add($toolbar, 0, 1)
$refresh = New-Object Windows.Forms.Button
$refresh.Text = 'Run workload'
$refresh.Size = [Drawing.Size]::new(140, 32)
$refresh.FlatStyle = 'Flat'
$refresh.FlatAppearance.BorderColor = $coherencyColor
$refresh.ForeColor = $primary
$refresh.BackColor = $surface
$toolbar.Controls.Add($refresh)
$status = New-MonitorLabel 'Ready' $coherencyColor 10 Bold
$status.Location = [Drawing.Point]::new(160, 7)
$toolbar.Controls.Add($status)

$chart = New-Object Windows.Forms.DataVisualization.Charting.Chart
$chart.Dock = 'Fill'
$chart.BackColor = $surface
$chart.AccessibleName = 'Simulated transfers by backend, in bytes'
$area = [Windows.Forms.DataVisualization.Charting.ChartArea]::new('Transfers')
$area.BackColor = $surface
$area.AxisY.Title = 'Bytes per workload'
$area.AxisY.TitleForeColor = $secondary
$area.AxisY.Minimum = 0
$area.AxisY.MajorGrid.LineColor = [Drawing.ColorTranslator]::FromHtml('#334155')
$area.AxisX.MajorGrid.Enabled = $false
foreach ($axis in $area.AxisX, $area.AxisY) {
    $axis.LabelStyle.ForeColor = $primary
    $axis.LineColor = $secondary
    $axis.MajorTickMark.LineColor = $secondary
}
$chart.ChartAreas.Add($area)
$legend = [Windows.Forms.DataVisualization.Charting.Legend]::new()
$legend.BackColor = $surface
$legend.ForeColor = $primary
$legend.Docking = 'Top'
$chart.Legends.Add($legend)
foreach ($name in 'Upload', 'Readback') {
    $series = [Windows.Forms.DataVisualization.Charting.Series]::new($name)
    $series.ChartType = 'Column'
    $series.Color = if ($name -eq 'Upload') { $uploadColor } else { $readbackColor }
    $series.IsValueShownAsLabel = $true
    $series.LabelForeColor = $primary
    $chart.Series.Add($series)
}
$layout.Controls.Add($chart, 0, 2)

$table = New-Object Windows.Forms.ListView
$table.Dock = 'Fill'
$table.Margin = [Windows.Forms.Padding]::new(3, 12, 3, 3)
$table.View = 'Details'
$table.FullRowSelect = $true
$table.BackColor = $surface
$table.ForeColor = $primary
$table.AccessibleName = 'Transfer counters by backend'
foreach ($column in 'Backend', 'Uploads', 'Readbacks', 'Upload bytes', 'Readback bytes', 'Backing bytes') {
    [void]$table.Columns.Add($column, 110)
}
$layout.Controls.Add($table, 0, 3)
$footer = New-MonitorLabel '' $secondary 9 Regular
$footer.Anchor = 'Left'
$layout.Controls.Add($footer, 0, 4)

function Update-Monitor {
    $refresh.Enabled = $false
    $status.Text = 'Running workload...'
    $status.ForeColor = $coherencyColor
    $status.Refresh()
    $table.Items.Clear()
    foreach ($series in $chart.Series) { $series.Points.Clear() }
    $footer.Text = ''
    try {
        $json = cargo run --quiet --locked --manifest-path $Manifest -p vuma-cli -- workload --json
        if ($LASTEXITCODE -ne 0) { throw 'Synthetic workload failed. See the terminal for details.' }
        $report = $json | ConvertFrom-Json
        if ($report.schema -ne 1 -or $report.mode -ne 'simulated' -or !$report.correct -or $report.results.Count -ne 3) {
            throw 'The workload returned an unsupported report.'
        }
        foreach ($row in $report.results) {
            [void]$chart.Series['Upload'].Points.AddXY([string]$row.backend, [double]$row.upload_bytes)
            [void]$chart.Series['Readback'].Points.AddXY([string]$row.backend, [double]$row.readback_bytes)
            $item = $table.Items.Add([string]$row.backend)
            foreach ($value in $row.uploads, $row.readbacks, $row.upload_bytes, $row.readback_bytes, $row.committed_bytes) {
                [void]$item.SubItems.Add(('{0:N0}' -f $value))
            }
        }
        $status.Text = 'All three backends match the expected output'
        $footer.Text = 'VUMA {0}  /  {1:N0}-byte payload  /  CPU storage for both modeled copies' -f $report.version, $report.payload_bytes
        if ($SmokeTest -and ($table.Items.Count -ne 3 -or $chart.Series['Readback'].Points.Count -ne 3 -or $table.Items[2].SubItems[4].Text -ne ('{0:N0}' -f 3072))) {
            throw 'Monitor did not render the expected readback counters.'
        }
    } catch {
        $status.Text = $_.Exception.Message
        $status.ForeColor = $errorColor
        if ($SmokeTest) { throw }
    } finally {
        $refresh.Enabled = $true
    }
}

$refresh.Add_Click({ Update-Monitor })
try {
    if ($SmokeTest) {
        $form.CreateControl()
        Update-Monitor
        Update-Monitor
        if ($Screenshot) {
            $form.Show()
            [Windows.Forms.Application]::DoEvents()
            $bitmap = [Drawing.Bitmap]::new($form.Width, $form.Height)
            try {
                $form.DrawToBitmap($bitmap, [Drawing.Rectangle]::new(0, 0, $bitmap.Width, $bitmap.Height))
                $bitmap.Save($Screenshot, [Drawing.Imaging.ImageFormat]::Png)
            } finally { $bitmap.Dispose() }
        }
        Write-Output 'Monitor smoke test passed.'
    } else {
        $form.Add_Shown({ Update-Monitor })
        [void]$form.ShowDialog()
    }
} finally { $form.Dispose() }
