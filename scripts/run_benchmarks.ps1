param(
    [ValidateSet("mock", "live", "both")]
    [string]$Mode = "both",
    [string]$ApiBase = "http://127.0.0.1:9191/v1",
    [string]$NineCoreBase = "http://127.0.0.1:9191"
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
Set-Location (Split-Path -Parent $PSScriptRoot)

Write-Host "=== Project NINE-Agent v0.2.0 Benchmark Runner (Mode: $Mode) ===" -ForegroundColor Cyan
cargo run --release -p nine-web --example bench_suite -- --mode $Mode --api-base $ApiBase --nine-core-base $NineCoreBase
