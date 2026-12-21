$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH

Push-Location $Root
try {
    Write-Host "[NINE-Agent] Running Rust workspace unit & integration tests..."
    cargo test --workspace
} finally {
    Pop-Location
}
