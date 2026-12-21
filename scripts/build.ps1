param(
    [switch]$DebugBuild
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH

Push-Location $Root
try {
    if ($DebugBuild) {
        Write-Host "[NINE-Agent] Building debug workspace..."
        cargo build --workspace
    } else {
        Write-Host "[NINE-Agent] Building optimized release binary (nine-agent.exe)..."
        cargo build --release --workspace
        $exe = Join-Path $Root "target\release\nine-agent.exe"
        if (Test-Path $exe) {
            $sizeMB = [math]::Round((Get-Item $exe).Length / 1MB, 2)
            Write-Host "[NINE-Agent] Built: $exe ($sizeMB MB)"
        }
    }
} finally {
    Pop-Location
}
