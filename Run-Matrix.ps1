param(
    [Parameter(Mandatory=$true)][string]$Output,
    [string]$PresentMon,
    [ValidateSet("sdr","hdr10","scrgb")][string]$Color = "sdr",
    [ValidateSet("fifo","immediate")][string]$Present = "fifo",
    [ValidateSet("clear","draws","fill")][string]$Workload = "clear",
    [uint32]$DrawCalls = 64,
    [uint32]$Seconds = 60,
    [uint32]$Repeats = 3,
    [uint32]$Cap = 0,
    [string]$Adapter,
    [string]$Executable = ""
)
$ErrorActionPreference = "Stop"
if (!$Executable) { $Executable = Join-Path $PSScriptRoot "target\release\renderpathbench.exe" }
if (!(Test-Path -LiteralPath $Executable)) { throw "Build first: cargo build --release --locked" }
$arguments = @("matrix","--out",$Output,"--color",$Color,"--present",$Present,"--workload",$Workload,"--draw-calls",("$DrawCalls"),"--seconds",("$Seconds"),"--repeats",("$Repeats"),"--cap",("$Cap"))
if ($PresentMon) { $arguments += @("--presentmon",$PresentMon) }
if ($Adapter) { $arguments += @("--adapter",$Adapter) }
& $Executable @arguments
if ($LASTEXITCODE -ne 0) { throw "RenderPathBench exited with $LASTEXITCODE" }
