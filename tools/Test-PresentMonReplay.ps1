param([Parameter(Mandatory=$true)][string]$Exe,[Parameter(Mandatory=$true)][string]$PresentMon)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
$PresentMon = (Resolve-Path $PresentMon).Path
# PresentMon v2.6.1's own pinned auxiliary test-data manifest:
# https://github.com/planetchili/IPMAuxTestData/blob/85b66afea8e1434858eec61080522a0dd82b9144/etl-manifest.json
$fixture = Join-Path $env:RUNNER_TEMP 'rpb-pm-replay'
New-Item -ItemType Directory -Force $fixture | Out-Null
$archive = Join-Path $fixture 'test_case_6.etl.tar.gz'
$etl = Join-Path $fixture 'test_case_6.etl'
$csv = Join-Path $fixture 'replayed.csv'
Invoke-WebRequest -Uri 'https://github.com/planetchili/IPMAuxTestData/releases/download/etl-update-20260512183913/test_case_6.etl.tar.gz' -OutFile $archive
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne '243D28A9B35DD95036EDFD8ED20C3F8BCC979EE4AAA14A5EEE8C8861FC3BF983') { throw 'Replay archive hash mismatch' }
# Extract the single expected entry, not arbitrary archive paths.
$entries = @(tar -tzf $archive)
if ($LASTEXITCODE -ne 0 -or $entries.Count -ne 1 -or $entries[0] -notin @('test_case_6.etl','./test_case_6.etl')) { throw "Unexpected replay archive entries: $entries" }
tar -xzf $archive -C $fixture $entries[0]
if ($LASTEXITCODE -ne 0 -or (Get-FileHash $etl -Algorithm SHA256).Hash -ne 'D6443DF4D09C3A5A17B53868599477693B4228F9F957F02C4C692E3237EF4662') { throw 'Replay ETL verification failed' }
$p = Start-Process -FilePath $PresentMon -ArgumentList @('--etl_file',('"' + $etl + '"'),'--v1_metrics','--qpc_time','--no_console_stats','--output_file',('"' + $csv + '"')) -PassThru -NoNewWindow -RedirectStandardOutput (Join-Path $fixture 'stdout.txt') -RedirectStandardError (Join-Path $fixture 'stderr.txt')
if (!$p.WaitForExit(120000)) { $p.Kill($true); $p.WaitForExit(); throw 'PresentMon replay timed out' }
Get-Content (Join-Path $fixture 'stderr.txt') -Tail 20
if ($p.ExitCode -ne 0 -or !(Test-Path $csv)) { throw "PresentMon replay failed: exit $($p.ExitCode)" }
Get-Content $csv -TotalCount 1
# Choose a PID with presented frames from the trace itself. Never join replay
# timestamps with an unrelated benchmark's application frames.
$groups = @(Import-Csv $csv | Where-Object { $_.Dropped -eq '0' -and $_.msUntilDisplayed -ne '' } | Group-Object ProcessID | Sort-Object Count -Descending)
if (!$groups.Count) { throw 'Upstream replay returned no displayed rows' }
$tracePid = [uint32]$groups[0].Name
$json = & $Exe inspect-presentmon --csv $csv --pid $tracePid
if ($LASTEXITCODE -ne 0) { throw 'Replay CSV parser failed' }
$result = ($json -join "`n") | ConvertFrom-Json
if ($result.shown -le 0 -or $null -eq $result.present_to_reported_display_ms -or $null -eq $result.gpu_active_reported_ms -or $null -eq $result.present_to_render_complete_reported_ms) { throw 'Replay parser produced no expected timing distributions' }
$json | Write-Host
New-Item -ItemType Directory -Force hosted-probe | Out-Null
$json | Set-Content -Encoding utf8 hosted-probe/presentmon-replay-summary.json
