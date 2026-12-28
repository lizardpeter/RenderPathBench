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
if ($valid['dx12'] -and $valid['vulkan']) {
  $pm=Join-Path (Get-Location) 'presentmon-ci.exe'
  Invoke-WebRequest -Uri 'https://github.com/GameTechDev/PresentMon/releases/download/v2.6.1/PresentMon-2.6.1-x64.exe' -OutFile $pm
  if((Get-FileHash $pm -Algorithm SHA256).Hash.ToLower() -ne '809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a'){throw 'PresentMon hash mismatch'}
  $null=Invoke-Probe -Name 'etw-sdr' -Arguments @('matrix','--out','hosted-probe/etw-sdr','--color','sdr','--present','immediate','--cap','60','--seconds','3','--warmup-seconds','5','--repeats','1','--presentmon','presentmon-ci.exe','--allow-capture-failure') -TimeoutSeconds 120
}
Write-Host 'The capability probe reports unsupported operations explicitly; virtual or software devices cannot establish physical presentation performance.'
