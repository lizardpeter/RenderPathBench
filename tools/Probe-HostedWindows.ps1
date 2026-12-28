param([string]$Exe = './prebuilt/renderpathbench.exe')
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
$root = Join-Path (Get-Location) 'hosted-probe'
New-Item -ItemType Directory -Force $root | Out-Null
$script:results = [System.Collections.Generic.List[object]]::new()
$system = [ordered]@{note='Hosted VM probe: never treat as physical GPU or display latency.'; os=(Get-CimInstance Win32_OperatingSystem | Select-Object Caption,BuildNumber,Version); graphics=@(Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,AdapterRAM,CurrentHorizontalResolution,CurrentVerticalResolution,CurrentRefreshRate); session=[System.Diagnostics.Process]::GetCurrentProcess().SessionId; interactive=[Environment]::UserInteractive; vulkanLoader=(Test-Path "$env:WINDIR\System32\vulkan-1.dll")}
try { Add-Type -AssemblyName System.Windows.Forms; $system.screens = @([System.Windows.Forms.Screen]::AllScreens | Select-Object DeviceName,Primary,Bounds) } catch { $system.screenError=$_.Exception.Message }
$system | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 (Join-Path $root 'system.json')
Get-Content (Join-Path $root 'system.json')
function Invoke-Probe {
  param([string]$Name,[string[]]$Arguments,[int]$TimeoutSeconds=45)
  $stdout=Join-Path $root "$Name.stdout.txt"
  $stderr=Join-Path $root "$Name.stderr.txt"
  $code=$null; $timedOut=$false; $errorText=$null
  try {
    $p=Start-Process -FilePath $Exe -ArgumentList $Arguments -PassThru -NoNewWindow -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    if (!$p.WaitForExit($TimeoutSeconds*1000)) { $timedOut=$true; $p.Kill($true); $p.WaitForExit() }
    $code=$p.ExitCode
  } catch { $errorText=$_.Exception.Message }
  $result=[pscustomobject]@{name=$Name;args=$Arguments;exitCode=$code;timedOut=$timedOut;error=$errorText}
  $script:results.Add($result)
  ConvertTo-Json -InputObject @($script:results.ToArray()) -Depth 6 | Set-Content -Encoding utf8 (Join-Path $root 'probe-results.json')
  Write-Host "$Name -> exit=$code timeout=$timedOut error=$errorText"
  if(Test-Path $stderr){Get-Content $stderr -Tail 15 | ForEach-Object {Write-Host $_}}
  if(Test-Path $stdout){Get-Content $stdout -Tail 8 | ForEach-Object {Write-Host $_}}
  return ($code -eq 0 -and !$timedOut -and !$errorText)
}
$null=Invoke-Probe -Name 'adapters' -Arguments @('adapters') -TimeoutSeconds 20
$null=Invoke-Probe -Name 'suite-plan' -Arguments @('suite','--out','hosted-probe/unused','--profile','cursor','--plan-only') -TimeoutSeconds 20
$valid=@{}
foreach($api in @('dx12','vulkan','vulkan-dxgi-copy')){
  $out="hosted-probe/$api-sdr"
  $valid[$api] = Invoke-Probe -Name "$api-sdr" -Arguments @('run','--api',$api,'--color','sdr','--present','immediate','--window','windowed','--width','640','--height','360','--cap','60','--seconds','3','--warmup-seconds','1','--cursor-test','--out',$out)
  if($valid[$api]) { $null=Invoke-Probe -Name "$api-sdr-analyze" -Arguments @('analyze','--run',$out) }
  $hdr="hosted-probe/$api-hdr"
  $hdrOk=Invoke-Probe -Name "$api-hdr" -Arguments @('run','--api',$api,'--color','hdr10','--present','immediate','--cap','60','--seconds','3','--warmup-seconds','1','--cursor-test','--pixel-capture','--out',$hdr)
  if($hdrOk) { $null=Invoke-Probe -Name "$api-hdr-analyze" -Arguments @('analyze','--run',$hdr) }
}
# The image includes Chromium browsers. Their vendor-supplied CPU ICD can
# exercise Win32 Vulkan WSI without claiming a physical GPU or matching a LUID.
if (!$valid['vulkan']) {
  $browserRoots=@("$env:ProgramFiles\Google\Chrome\Application", "${env:ProgramFiles(x86)}\Microsoft\Edge\Application", "$env:ProgramFiles\Microsoft\Edge\Application")
  $icds=@($browserRoots | Where-Object {Test-Path $_} | ForEach-Object {Get-ChildItem -Path $_ -Filter 'vk_swiftshader.dll' -Recurse -File -ErrorAction SilentlyContinue})
  foreach($icd in ($icds | Select-Object -First 2)){
    $name="software-vulkan-$($icd.Directory.Name)"
    Write-Host ("Trying bundled software ICD " + $icd.FullName + " SHA256=" + (Get-FileHash $icd.FullName -Algorithm SHA256).Hash)
    $pathArg='"' + $icd.FullName + '"'
    $ok=Invoke-Probe -Name $name -Arguments @('run','--api','vulkan','--software-vulkan-icd',$pathArg,'--color','sdr','--present','fifo','--window','windowed','--width','640','--height','360','--cap','30','--seconds','3','--warmup-seconds','1','--cursor-test','--marker-only','--out',"hosted-probe/$name")
    if($ok){$null=Invoke-Probe -Name "$name-analyze" -Arguments @('analyze','--run',"hosted-probe/$name");break}
  }
  if(!$icds.Count){Write-Host 'No browser-bundled SwiftShader ICD found.'}
}
if ($valid['dx12']) {
  $captureOk=Invoke-Probe -Name 'dx12-sdr-desktop' -Arguments @('run','--api','dx12','--color','sdr','--present','immediate','--cap','60','--seconds','5','--warmup-seconds','3','--cursor-test','--pixel-capture','--capture-format','bgra8','--out','hosted-probe/dx12-sdr-desktop')
  if($captureOk){$null=Invoke-Probe -Name 'dx12-sdr-desktop-analyze' -Arguments @('analyze','--run','hosted-probe/dx12-sdr-desktop')}
  foreach($file in @('desktop-status.json','desktop-worker.stderr.log')){
    $path=Join-Path 'hosted-probe/dx12-sdr-desktop' $file
    if(Test-Path $path){Get-Content $path -Tail 20 | ForEach-Object {Write-Host $_}}
  }
}
if ($valid['dx12']) {
  $pm=Join-Path (Get-Location) 'presentmon-ci.exe'
  Invoke-WebRequest -Uri 'https://github.com/GameTechDev/PresentMon/releases/download/v2.6.1/PresentMon-2.6.1-x64.exe' -OutFile $pm
  if((Get-FileHash $pm -Algorithm SHA256).Hash.ToLower() -ne '809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a'){throw 'PresentMon hash mismatch'}
  # Run ETW for native DX12 alone, even when the VM has no native Vulkan ICD.
  # Capture all processes on this disposable hosted VM to distinguish a
  # name-filter failure from an absent target ETW stream. Exact PID is still
  # required by the benchmark analyzer; other processes do not contribute.
  $pmArgs=@('--v1_metrics','--qpc_time','--timed','15','--terminate_after_timed','--track_etw_status','--session_name',"RenderPathBench-CI-$PID",'--output_file','hosted-probe/dx12-etw.csv')
  $collector=Start-Process -FilePath $pm -ArgumentList $pmArgs -PassThru -NoNewWindow -RedirectStandardOutput (Join-Path $root 'etw-stdout.txt') -RedirectStandardError (Join-Path $root 'etw-stderr.txt')
  Start-Sleep -Seconds 1
  $ok=Invoke-Probe -Name 'dx12-etw-render' -Arguments @('run','--api','dx12','--color','sdr','--present','immediate','--cap','60','--seconds','5','--warmup-seconds','3','--out','hosted-probe/dx12-etw')
  if(!$collector.WaitForExit(25000)){$collector.Kill($true);$collector.WaitForExit();Write-Host 'ETW collector timed out'}
  Write-Host "ETW collector exit=$($collector.ExitCode)"
  Get-Content (Join-Path $root 'etw-stderr.txt') -Tail 20 | ForEach-Object {Write-Host $_}
  Get-Content (Join-Path $root 'etw-stdout.txt') -Tail 20 | ForEach-Object {Write-Host $_}
  if(Test-Path 'hosted-probe/dx12-etw.csv'){
    Get-Content 'hosted-probe/dx12-etw.csv' -TotalCount 1 | Write-Host
    Import-Csv 'hosted-probe/dx12-etw.csv' | Group-Object Application,ProcessID | Select-Object -First 20 Name,Count | Format-Table | Out-String | Write-Host
  } else { Write-Host 'ETW collector returned no CSV; no display timings will be claimed.' }
  if($ok -and $collector.ExitCode -eq 0 -and (Test-Path 'hosted-probe/dx12-etw.csv')){
    $null=Invoke-Probe -Name 'dx12-etw-analysis' -Arguments @('analyze','--run','hosted-probe/dx12-etw','--presentmon','hosted-probe/dx12-etw.csv')
  }
}
Write-Host 'The capability probe reports unsupported operations explicitly; virtual or software devices cannot establish physical presentation performance.'
