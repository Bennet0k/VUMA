# SPDX-License-Identifier: MPL-2.0

param(
    [Parameter(Mandatory)][string]$Manifest,
    [switch]$SmokeTest,
    [string]$Screenshot,
    [string]$QueueReport,
    [string]$ResidencyReport,
    [string]$SparseReport,
    [switch]$Follow
)

$ErrorActionPreference = 'Stop'
if (@($QueueReport, $ResidencyReport, $SparseReport | Where-Object { $_ }).Count -gt 1) {
    throw 'Choose one hardware capture.'
}
$hardwareReport = $QueueReport -or $ResidencyReport -or $SparseReport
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
$tableHeight = if ($hardwareReport) { 180 } else { 142 }
$toolbarHeight = if ($Follow) { 80 } else { 46 }
foreach ($height in 90, $toolbarHeight, 0, $tableHeight, 30) {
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
} elseif ($ResidencyReport) {
    'Hardware replay  /  DXGI memory budget'
} elseif ($SparseReport) {
    'Hardware replay  /  D3D12 tile mappings'
} else { 'CPU-only simulation  /  Synthetic buffer coherency' }
$subtitle = New-MonitorLabel $subtitleText $secondary 11 Regular
$subtitle.Location = [Drawing.Point]::new(3, 54)
$header.Controls.Add($subtitle)

$toolbar = New-Object Windows.Forms.Panel
$toolbar.Dock = 'Fill'
$layout.Controls.Add($toolbar, 0, 1)
$refresh = New-Object Windows.Forms.Button
$refresh.Text = if ($hardwareReport) { 'Reload capture' } else { 'Run workload' }
$refresh.Size = [Drawing.Size]::new(140, 32)
$refresh.FlatStyle = 'Flat'
$refresh.FlatAppearance.BorderColor = $coherencyColor
$refresh.ForeColor = $primary
$refresh.BackColor = $surface
$toolbar.Controls.Add($refresh)
$status = New-MonitorLabel 'Ready' $coherencyColor 10 Bold
$status.Location = [Drawing.Point]::new(160, 7)
$toolbar.Controls.Add($status)

$script:captures = [Collections.Generic.List[object]]::new()
$script:updatingHistory = $false
$script:sessionImported = $false
if ($QueueReport) {
    $history = [Windows.Forms.ComboBox]::new()
    $history.Location = [Drawing.Point]::new(0, 40)
    $history.Size = [Drawing.Size]::new(330, 28)
    $history.AccessibleName = 'Captured reports'
    $history.DropDownStyle = 'DropDownList'
    $history.BackColor = $surface
    $history.ForeColor = $primary
    [void]$history.Items.Add('Follow latest capture')
    $history.SelectedIndex = 0
    $history.Visible = [bool]$Follow
    $toolbar.Controls.Add($history)
}

$chart = New-Object Windows.Forms.DataVisualization.Charting.Chart
$chart.Dock = 'Fill'
$chart.BackColor = $surface
$chart.AccessibleName = if ($QueueReport) { 'Captured GPU stage durations, in microseconds' } elseif ($ResidencyReport) { 'DXGI memory usage, in mebibytes' } elseif ($SparseReport) { 'Tile mapping calls and uploads by stage' } else { 'Simulated transfers by backend, in bytes' }
$area = [Windows.Forms.DataVisualization.Charting.ChartArea]::new('Transfers')
$area.BackColor = $surface
$area.AxisY.Title = if ($QueueReport) { 'GPU duration (us)' } elseif ($ResidencyReport) { 'Reported usage (MiB)' } elseif ($SparseReport) { 'Operations per stage' } else { 'Bytes per workload' }
$area.AxisY.TitleForeColor = $secondary
$area.AxisY.Minimum = 0
if ($SparseReport) { $area.AxisY.Interval = 1 }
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
$seriesNames = if ($QueueReport) { @('Upload', 'Compute', 'Readback') } elseif ($ResidencyReport) { @('Local', 'Non-local') } elseif ($SparseReport) { @('Mapping calls', 'Uploads') } else { @('Upload', 'Readback') }
foreach ($name in $seriesNames) {
    $series = [Windows.Forms.DataVisualization.Charting.Series]::new($name)
    $series.ChartType = 'Column'
    $series.Color = switch ($name) { 'Upload' { $uploadColor } 'Local' { $uploadColor } 'Mapping calls' { $uploadColor } 'Compute' { $coherencyColor } default { $readbackColor } }
    $series.IsValueShownAsLabel = $true
    $series.LabelForeColor = $primary
    if ($QueueReport -or $ResidencyReport) { $series.LabelFormat = '0.00' }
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
$table.AccessibleName = if ($QueueReport) { 'Hardware queue stage timing' } elseif ($ResidencyReport) { 'DXGI budget snapshots and placement' } elseif ($SparseReport) { 'D3D12 tile mappings by completed fence' } else { 'Transfer counters by backend' }
$columns = if ($QueueReport) { @('Job', 'Stage', 'Begin (ns)', 'End (ns)', 'Duration (us)') } elseif ($ResidencyReport) {
    @('Step', 'Placement', 'Local budget', 'Local usage', 'Non-local budget', 'Non-local usage')
} elseif ($SparseReport) {
    @('Fence', 'First buffer and tile', 'Second buffer and tile', 'Mapping calls', 'Uploads')
} else {
    @('Backend', 'Uploads', 'Readbacks', 'Upload bytes', 'Readback bytes', 'Backing bytes')
}
$residencyWidths = @(54, 100, 112, 112, 132, 132)
$sparseWidths = @(65, 155, 155, 120, 94)
for ($index = 0; $index -lt $columns.Count; $index++) {
    $width = if ($ResidencyReport) { $residencyWidths[$index] } elseif ($SparseReport) { $sparseWidths[$index] } else { 110 }
    [void]$table.Columns.Add($columns[$index], $width)
}
$layout.Controls.Add($table, 0, 3)
$footer = New-MonitorLabel '' $secondary 9 Regular
$footer.Anchor = 'Left'
$layout.Controls.Add($footer, 0, 4)

function Read-CaptureText($path) {
    $file = Get-Item -LiteralPath $path
    if ($file.PSIsContainer -or $file.Length -gt 65536) { throw 'Expected a VUMA capture up to 64 KiB.' }
    $stream = [IO.File]::Open($file.FullName, 'Open', 'Read', ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
    try {
        if ($stream.Length -gt 65536) { throw 'The VUMA capture grew beyond 64 KiB.' }
        $reader = [IO.StreamReader]::new($stream)
        try { $content = $reader.ReadToEnd() } finally { $reader.Dispose() }
        return $content
    } finally { $stream.Dispose() }
}

function Convert-QueueCapture($report, $content, [int]$batch = 0) {
    $sequence = [Math]::Max(1, $batch)
    if ($report.schema -ne 1 -or $report.mode -ne 'hardware-queues' -or
        $report.correct -isnot [bool] -or !$report.correct -or
        $report.jobs -notin 1, 2 -or $report.compute_fence -ne ($sequence * $report.jobs) -or
        $report.copy_fence -ne ($sequence * 2 * $report.jobs) -or $report.bytes_verified -ne (4096 * $report.jobs)) {
        throw 'This capture is not a verified VUMA hardware queue report.'
    }

    $summary = 'Copy fence {0}  /  Compute fence {1}  /  {2:N0} verified bytes' -f $report.copy_fence, $report.compute_fence, $report.bytes_verified
    $label = 'Capture at {0:HH:mm:ss.fff}' -f (Get-Date)
    if ($batch -gt 0) {
        $summary += '  /  Batch {0}' -f $batch
        $label = 'Batch {0}' -f $batch
    } elseif (($report.capture_index -is [int] -or $report.capture_index -is [long]) -and $report.capture_index -ge 1) {
        $summary += '  /  Capture {0}' -f $report.capture_index
        $label = 'Capture {0} at {1:HH:mm:ss.fff}' -f $report.capture_index, (Get-Date)
    }
    $capture = [pscustomobject]@{
        Content = $content
        Label = $label
        Summary = $summary
        Jobs = $report.jobs
        Rows = @()
    }
    if ($null -eq $report.timings) { return $capture }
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
    $capture.Rows = @($rows)
    return $capture
}

function Show-QueueCapture($capture) {
    Clear-MonitorRows
    $status.ForeColor = $coherencyColor
    $footer.Text = $capture.Summary
    if (!$capture.Rows.Count) {
        $status.Text = 'Verified capture. GPU timestamps were unavailable.'
        return
    }
    foreach ($row in $capture.Rows) {
        [void]$chart.Series[$row.Stage].Points.AddXY(('Job {0}' -f $row.Job), $row.Duration)
        $item = $table.Items.Add([string]$row.Job)
        foreach ($value in $row.Stage, ('{0:N0}' -f $row.Begin), ('{0:N0}' -f $row.End), ('{0:N2}' -f $row.Duration)) {
            [void]$item.SubItems.Add($value)
        }
    }
    if ($SmokeTest -and ($table.Items.Count -ne (3 * $capture.Jobs) -or
        $chart.Series['Compute'].Points.Count -ne $capture.Jobs)) { throw 'Failed to render hardware capture.' }
    $status.Text = '{0} hardware jobs match CPU Reference' -f $capture.Jobs
}

function Show-ResidencyCapture {
    $report = (Read-CaptureText $ResidencyReport) | ConvertFrom-Json
    if ($report.schema -ne 1 -or $report.mode -ne 'hardware-residency' -or
        $report.correct -isnot [bool] -or !$report.correct -or $report.steps.Count -ne 5 -or
        $report.restorations -notin 0,1,2 -or $report.evictions -notin 0,1,2 -or
        $report.fence -ne (5 + $report.restorations) -or $report.bytes_verified -ne (4096 * $report.fence)) {
        throw 'This capture is not a verified VUMA residency report.'
    }
    foreach ($step in $report.steps) {
        if ($step.placement -notin 'resident', 'staged') { throw 'Invalid residency placement.' }
        foreach ($field in 'local_budget', 'local_usage', 'non_local_budget', 'non_local_usage') {
            $value = $step.$field
            if (($value -isnot [int] -and $value -isnot [long]) -or $value -lt 0) {
                throw 'Invalid DXGI budget or usage value.'
            }
        }
    }
    Clear-MonitorRows
    $number = 0
    foreach ($step in $report.steps) {
        $number++
        [void]$chart.Series['Local'].Points.AddXY("Step $number", ([double]$step.local_usage / 1MB))
        [void]$chart.Series['Non-local'].Points.AddXY("Step $number", ([double]$step.non_local_usage / 1MB))
        $item = $table.Items.Add([string]$number)
        [void]$item.SubItems.Add($step.placement)
        foreach ($field in 'local_budget', 'local_usage', 'non_local_budget', 'non_local_usage') {
            [void]$item.SubItems.Add(('{0:N0}' -f $step.$field))
        }
    }
    $status.Text = '{0} evictions  /  {1} restorations' -f $report.evictions, $report.restorations
    if (($report.notifications + $report.wait_timeouts) -eq 5) {
        $status.Text += '  /  DXGI events {0}  /  Timeouts {1}' -f $report.notifications, $report.wait_timeouts
    }
    $footer.Text = 'Fence {0}  /  {1:N0} verified bytes  /  Table values in bytes' -f $report.fence, $report.bytes_verified
    if ($SmokeTest -and ($table.Items.Count -ne 5 -or $chart.Series['Local'].Points.Count -ne 5 -or
        $chart.Series['Non-local'].Points[0].YValues[0] -ne ([double]$report.steps[0].non_local_usage / 1MB))) {
        throw 'Failed to render residency capture.'
    }
}

function Show-SparseCapture {
    $report = (Read-CaptureText $SparseReport) | ConvertFrom-Json
    if ($report.schema -ne 1 -or $report.mode -ne 'hardware-sparse' -or
        $report.correct -isnot [bool] -or !$report.correct -or $report.stages.Count -ne 4 -or
        $report.allocation -notin 'reserved','committed' -or
        $report.virtual_bytes -ne 786432 -or $report.bytes_verified -ne 32768) {
        throw 'This capture is not a verified VUMA sparse report.'
    }
    $reserved = $report.allocation -eq 'reserved'
    $expectedBytes = if ($reserved) { 131072 } else { 786432 }
    $expectedMaps = if ($reserved) { 8 } else { 0 }
    if ($report.allocated_bytes -ne $expectedBytes -or $report.mapping_calls -ne $expectedMaps) {
        throw 'Invalid sparse allocation totals.'
    }
    for ($index = 0; $index -lt $report.stages.Count; $index++) {
        $step = $report.stages[$index]
        $expectedUploads = if ($index -eq 0) { 2 } else { 1 }
        if ($step.fence -ne ($index + 1) -or $step.mapping_calls -ne ($expectedMaps / 4) -or
            $step.uploads -ne $expectedUploads -or
            $step.first_resource -notin 0,1,2 -or $step.second_resource -notin 0,1,2 -or
            $step.first_resource -eq $step.second_resource -or
            $step.first_tile -notin 0,1,2,3 -or $step.second_tile -notin 0,1,2,3) {
            throw 'Invalid sparse stage.'
        }
    }
    Clear-MonitorRows
    foreach ($step in $report.stages) {
        $label = 'Fence {0}' -f $step.fence
        $mappingPoints = $chart.Series['Mapping calls'].Points
        $uploadPoints = $chart.Series['Uploads'].Points
        $mappingPoints[$mappingPoints.AddY([double]$step.mapping_calls)].AxisLabel = $label
        $uploadPoints[$uploadPoints.AddY([double]$step.uploads)].AxisLabel = $label
        $item = $table.Items.Add([string]$step.fence)
        $first = 'Buffer {0}, tile {1}' -f $step.first_resource, $step.first_tile
        $second = 'Buffer {0}, tile {1}' -f $step.second_resource, $step.second_tile
        foreach ($value in $first, $second, $step.mapping_calls, $step.uploads) {
            [void]$item.SubItems.Add([string]$value)
        }
    }
    $status.Text = '{0} allocation  /  {1} mapping calls' -f $report.allocation, $report.mapping_calls
    $footer.Text = '{0:N0} virtual bytes  /  {1:N0} allocated bytes  /  {2:N0} verified bytes' -f $report.virtual_bytes, $report.allocated_bytes, $report.bytes_verified
    if ($SmokeTest -and ($table.Items.Count -ne 4 -or $chart.Series['Mapping calls'].Points.Count -ne 4 -or
        $chart.Series['Mapping calls'].Points[0].YValues[0] -ne $report.stages[0].mapping_calls)) {
        throw 'Failed to render sparse capture.'
    }
}

function Clear-MonitorRows {
    $table.Items.Clear()
    foreach ($series in $chart.Series) { $series.Points.Clear() }
    $footer.Text = ''
}

function Show-SelectedCapture {
    if (!$script:captures.Count) { return }
    $index = [Math]::Max(0, $history.SelectedIndex - 1)
    Show-QueueCapture $script:captures[$index]
}

function Import-QueueSession($report) {
    if ($report.schema -ne 1 -or $report.correct -isnot [bool] -or !$report.correct -or
        $report.captures.Count -lt 1 -or $report.captures.Count -gt 32) {
        throw 'This capture is not a verified VUMA queue session.'
    }
    $batch = 0
    $checked = foreach ($capture in $report.captures) {
        $batch++
        Convert-QueueCapture $capture $null $batch
    }
    $script:captures.Clear()
    foreach ($entry in $checked) { $script:captures.Insert(0, $entry) }
    $script:sessionImported = $true
    $history.Visible = $true
    $layout.RowStyles[1].Height = 80
    Set-HistoryChoices 0 'Latest batch'
    Show-SelectedCapture
}

function Add-QueueCapture($capture) {
    if ($script:captures.Count -and $script:captures[0].Content -ceq $capture.Content) {
        Show-SelectedCapture
        return
    }
    $selection = $history.SelectedIndex
    $script:captures.Insert(0, $capture)
    if ($script:captures.Count -gt 30) { $script:captures.RemoveAt(30) }
    $selectedIndex = if ($selection -gt 0) { [Math]::Min($selection + 1, $script:captures.Count) } else { 0 }
    Set-HistoryChoices $selectedIndex 'Follow latest capture'
    Show-SelectedCapture
}

function Set-HistoryChoices($selectedIndex, $latestLabel) {
    $script:updatingHistory = $true
    $history.BeginUpdate()
    try {
        $history.Items.Clear()
        [void]$history.Items.Add($latestLabel)
        foreach ($entry in $script:captures) { [void]$history.Items.Add($entry.Label) }
        $history.SelectedIndex = $selectedIndex
    } finally {
        $history.EndUpdate()
        $script:updatingHistory = $false
    }
}

$script:lastCaptureWrite = $null

function Update-Monitor {
    $refresh.Enabled = $false
    $status.Text = if ($hardwareReport) { 'Reading capture...' } else { 'Running workload...' }
    $status.ForeColor = $coherencyColor
    $status.Refresh()
    try {
        if ($QueueReport) {
            if ($Follow -and !(Test-Path -LiteralPath $QueueReport -PathType Leaf)) {
                $status.Text = 'Waiting for first capture'
                return
            }
            $changedAt = [IO.File]::GetLastWriteTimeUtc($QueueReport)
            $content = Read-CaptureText $QueueReport
            $report = $content | ConvertFrom-Json
            if ($report.mode -eq 'hardware-queue-session') {
                Import-QueueSession $report
            } else {
                $capture = Convert-QueueCapture $report $content
                if ($script:sessionImported) {
                    $script:captures.Clear()
                    $script:sessionImported = $false
                    $history.Visible = [bool]$Follow
                    $layout.RowStyles[1].Height = $toolbarHeight
                    Set-HistoryChoices 0 'Follow latest capture'
                }
                if ($Follow) { Add-QueueCapture $capture } else { Show-QueueCapture $capture }
            }
            $script:lastCaptureWrite = $changedAt
            return
        }
        if ($ResidencyReport) {
            Show-ResidencyCapture
            return
        }
        if ($SparseReport) {
            Show-SparseCapture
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
if ($QueueReport) {
    $history.Add_SelectedIndexChanged({
        if (!$script:updatingHistory) { Show-SelectedCapture }
    })
}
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
        if ($script:sessionImported) {
            $count = $script:captures.Count
            $history.SelectedIndex = $count
            if (!$footer.Text.EndsWith('Batch 1')) { throw 'Failed to replay the first batch.' }
            $history.SelectedIndex = 0
            if (!$footer.Text.EndsWith("Batch $count")) { throw 'Failed to replay the newest batch.' }
        } elseif ($Follow) {
            $saved = $script:captures[0]
            $history.SelectedIndex = 1
            $fixture = [pscustomobject]@{
                Content = 'smoke-test-capture'
                Label = 'Smoke test capture'
                Summary = 'Smoke test capture'
                Jobs = $saved.Jobs
                Rows = $saved.Rows
            }
            Add-QueueCapture $fixture
            if ($history.SelectedIndex -ne 2 -or $footer.Text -ne $saved.Summary) {
                throw 'Monitor did not retain the selected capture during a live update.'
            }
            $history.SelectedIndex = 0
            if ($footer.Text -ne $fixture.Summary) { throw 'Monitor did not return to the latest capture.' }
            $script:captures.RemoveAt(0)
            $history.Items.RemoveAt(1)
            Show-SelectedCapture
        }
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
