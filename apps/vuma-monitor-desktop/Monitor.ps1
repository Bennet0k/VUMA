# SPDX-License-Identifier: MPL-2.0

param(
    [Parameter(Mandatory)][string]$Manifest,
    [switch]$SmokeTest,
    [string]$Screenshot,
    [string]$QueueReport,
    [switch]$Follow
)

$ErrorActionPreference = 'Stop'
if ($Follow -and !$QueueReport) { throw 'Following requires a hardware queue capture path.' }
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
$tableHeight = if ($QueueReport) { 180 } else { 142 }
foreach ($height in 90, 46, 0, $tableHeight, 30) {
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
$subtitleText = if ($Follow) { 'Hardware capture feed  /  D3D12 copy and compute queues' } elseif ($QueueReport) {
    'Hardware replay  /  D3D12 copy and compute queues'
} else { 'CPU-only simulation  /  Synthetic buffer coherency' }
$subtitle = New-MonitorLabel $subtitleText $secondary 11 Regular
$subtitle.Location = [Drawing.Point]::new(3, 54)
$header.Controls.Add($subtitle)

$toolbar = New-Object Windows.Forms.Panel
$toolbar.Dock = 'Fill'
$layout.Controls.Add($toolbar, 0, 1)
$refresh = New-Object Windows.Forms.Button
$refresh.Text = if ($QueueReport) { 'Reload capture' } else { 'Run workload' }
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
$chart.AccessibleName = if ($QueueReport) { 'Captured GPU stage durations, in microseconds' } else { 'Simulated transfers by backend, in bytes' }
$area = [Windows.Forms.DataVisualization.Charting.ChartArea]::new('Transfers')
$area.BackColor = $surface
$area.AxisY.Title = if ($QueueReport) { 'GPU duration (us)' } else { 'Bytes per workload' }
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
$seriesNames = if ($QueueReport) { @('Upload', 'Compute', 'Readback') } else { @('Upload', 'Readback') }
foreach ($name in $seriesNames) {
    $series = [Windows.Forms.DataVisualization.Charting.Series]::new($name)
    $series.ChartType = 'Column'
    $series.Color = switch ($name) { 'Upload' { $uploadColor } 'Compute' { $coherencyColor } default { $readbackColor } }
    $series.IsValueShownAsLabel = $true
    $series.LabelForeColor = $primary
    if ($QueueReport) { $series.LabelFormat = '0.00' }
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
$table.AccessibleName = if ($QueueReport) { 'Hardware queue stage timing' } else { 'Transfer counters by backend' }
$columns = if ($QueueReport) { @('Job', 'Stage', 'Begin (ns)', 'End (ns)', 'Duration (us)') } else {
    @('Backend', 'Uploads', 'Readbacks', 'Upload bytes', 'Readback bytes', 'Backing bytes')
}
foreach ($column in $columns) {
    [void]$table.Columns.Add($column, 110)
}
$layout.Controls.Add($table, 0, 3)
$footer = New-MonitorLabel '' $secondary 9 Regular
$footer.Anchor = 'Left'
$layout.Controls.Add($footer, 0, 4)

function Read-QueueCapture {
    $file = Get-Item -LiteralPath $QueueReport
    if ($file.PSIsContainer -or $file.Length -gt 65536) { throw 'Expected a VUMA queue capture up to 64 KiB.' }
    $stream = [IO.File]::Open($file.FullName, 'Open', 'Read', ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
    try {
        if ($stream.Length -gt 65536) { throw 'The VUMA capture grew beyond 64 KiB.' }
        $reader = [IO.StreamReader]::new($stream)
        try { $report = $reader.ReadToEnd() | ConvertFrom-Json } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
    if ($report.schema -ne 1 -or $report.mode -ne 'hardware-queues' -or
        $report.correct -isnot [bool] -or !$report.correct -or
        $report.jobs -notin 1, 2 -or $report.compute_fence -ne $report.jobs -or
        $report.copy_fence -ne (2 * $report.jobs) -or $report.bytes_verified -ne (4096 * $report.jobs)) {
        throw 'This capture is not a verified VUMA hardware queue report.'
    }

    $summary = 'Copy fence {0}  /  Compute fence {1}  /  {2:N0} verified bytes' -f $report.copy_fence, $report.compute_fence, $report.bytes_verified
    if ($report.capture_index -is [int] -and $report.capture_index -ge 1) {
        $summary += '  /  Capture {0}' -f $report.capture_index
    }
    if ($null -eq $report.timings) {
        Clear-MonitorRows
        $footer.Text = $summary
        $status.Text = 'Verified capture. GPU timestamps were unavailable.'
        return
    }
    if ($report.timings.Count -ne $report.jobs) { throw 'Timing rows do not match the capture job count.' }
    $rows = foreach ($index in 0..($report.jobs - 1)) {
        foreach ($stage in 'Upload', 'Compute', 'Readback') {
            $interval = $report.timings[$index].$stage
            if ($null -eq $interval -or
                ($interval.begin_ns -isnot [int] -and $interval.begin_ns -isnot [long]) -or
                ($interval.end_ns -isnot [int] -and $interval.end_ns -isnot [long]) -or
                $interval.end_ns -lt $interval.begin_ns) {
                throw 'The capture contains an invalid GPU interval.'
            }
            [pscustomobject]@{
                Job = $index + 1
                Stage = $stage
                Begin = [long]$interval.begin_ns
                End = [long]$interval.end_ns
                Duration = ([double]$interval.end_ns - [double]$interval.begin_ns) / 1000
            }
        }
    }
    Clear-MonitorRows
    $footer.Text = $summary
    foreach ($row in $rows) {
        [void]$chart.Series[$row.Stage].Points.AddXY(('Job {0}' -f $row.Job), $row.Duration)
        $item = $table.Items.Add([string]$row.Job)
        foreach ($value in $row.Stage, ('{0:N0}' -f $row.Begin), ('{0:N0}' -f $row.End), ('{0:N2}' -f $row.Duration)) {
            [void]$item.SubItems.Add($value)
        }
    }
    if ($SmokeTest -and ($table.Items.Count -ne (3 * $report.jobs) -or
        $chart.Series['Compute'].Points.Count -ne $report.jobs)) { throw 'Failed to render hardware capture.' }
    $status.Text = '{0} hardware jobs match CPU Reference' -f $report.jobs
}

function Clear-MonitorRows {
    $table.Items.Clear()
    foreach ($series in $chart.Series) { $series.Points.Clear() }
    $footer.Text = ''
}

$script:lastCaptureWrite = $null

function Update-Monitor {
    $refresh.Enabled = $false
    $status.Text = if ($QueueReport) { 'Reading capture...' } else { 'Running workload...' }
    $status.ForeColor = $coherencyColor
    $status.Refresh()
    try {
        if ($QueueReport) {
            if ($Follow -and !(Test-Path -LiteralPath $QueueReport -PathType Leaf)) {
                $status.Text = 'Waiting for first capture'
                return
            }
            $changedAt = [IO.File]::GetLastWriteTimeUtc($QueueReport)
            Read-QueueCapture
            $script:lastCaptureWrite = $changedAt
            return
        }
        Clear-MonitorRows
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
$timer = $null
if ($Follow) {
    $timer = New-Object Windows.Forms.Timer
    $timer.Interval = 400
    $timer.Add_Tick({
        if ((Test-Path -LiteralPath $QueueReport -PathType Leaf) -and
            [IO.File]::GetLastWriteTimeUtc($QueueReport) -ne $script:lastCaptureWrite) {
            Update-Monitor
        }
    })
}
try {
    if ($SmokeTest) {
        $form.CreateControl()
        if ($timer) {
            $timer.Start()
            $deadline = [Diagnostics.Stopwatch]::StartNew()
            while ($null -eq $script:lastCaptureWrite -and $deadline.ElapsedMilliseconds -lt 2500) {
                [Windows.Forms.Application]::DoEvents()
                Start-Sleep -Milliseconds 20
            }
            if ($null -eq $script:lastCaptureWrite) { throw 'The capture timer did not load the report.' }
        }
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
        $form.Add_Shown({
            Update-Monitor
            if ($timer) { $timer.Start() }
        })
        [void]$form.ShowDialog()
    }
} finally {
    if ($timer) { $timer.Dispose() }
    $form.Dispose()
}
