# Quick quality gate: fmt check + clippy (-D warnings) + tests.
# Usage: .\scripts\check.ps1
# Note: native commands do not set $ErrorActionPreference, so check $LASTEXITCODE explicitly.
$Root = Split-Path -Parent $PSScriptRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH

Push-Location $Root
try {
    Write-Host "[NINE-Agent] cargo fmt --all -- --check ..."
    cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { throw "cargo fmt --all -- --check failed" }

    Write-Host "[NINE-Agent] cargo clippy --workspace --all-targets -- -D warnings ..."
    cargo clippy --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }

    Write-Host "[NINE-Agent] cargo test --workspace ..."
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    Write-Host "[NINE-Agent] All checks passed."
} finally {
    Pop-Location
}
