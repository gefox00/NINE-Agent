<#
.SYNOPSIS
  Stop the running nine-agent.exe, rebuild the release binary, and restart it
  with the same arguments it was started with (falling back to the known
  default web invocation).

.DESCRIPTION
  The running process locks target\release\nine-agent.exe, so `cargo build
  --release` fails with "アクセスが拒否されました (os error 5)" until the
  process is stopped. This script:

    1. Captures the current command line of any running nine-agent.exe.
    2. Stops it (Stop-Process -Force) and waits for the process to exit.
    3. Runs `cargo build --workspace --release` (PATH is fixed up first).
    4. Restarts the new binary with the captured arguments (or the default
       web invocation if no process was running).
    5. Polls http://127.0.0.1:9195/health until it answers or times out.

  Run it from the workspace root (or anywhere; the script resolves the
  workspace root from its own location):

      .\scripts\restart_nine_agent.ps1

  Optional parameters:
      -SkipBuild   Restart the existing binary without rebuilding.
      -HealthTimeoutSec <n>   Seconds to wait for /health (default 60).
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$StrictBuild,   # Build failure aborts instead of restarting the old binary
    [int]$HealthTimeoutSec = 60
)

$ErrorActionPreference = 'Stop'

# Workspace root = parent of this script's directory.
$Root = Split-Path -Parent $PSScriptRoot
$Exe  = Join-Path $Root 'target\release\nine-agent.exe'
$HealthUrl = 'http://127.0.0.1:9195/health'

# Default invocation (matches the one currently in use).
$DefaultArgs = @(
    '--workspace', $Root,
    '--mode', 'auto-edit',
    '--api-base', 'http://127.0.0.1:9191/v1',
    '--nine-core-base', 'http://127.0.0.1:9191',
    'web', '--host', '127.0.0.1', '--port', '9195',
    '--mobile-port', '9196', '--mobile-host', '0.0.0.0'
)

Write-Host "== nine-agent restart ==" -ForegroundColor Cyan
Write-Host "Workspace: $Root"
Write-Host "Binary   : $Exe"

# --- 1. Capture current command line, then stop the process -----------------
$procs = @(Get-CimInstance Win32_Process -Filter "Name='nine-agent.exe'" -ErrorAction SilentlyContinue)
$restartArgs = $DefaultArgs
if ($procs.Count -gt 0) {
    foreach ($p in $procs) {
        Write-Host "Stopping PID $($p.ProcessId) ..."
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
    }
    # Wait until all captured PIDs are gone (release the exe file lock).
    $deadline = (Get-Date).AddSeconds(15)
    do {
        Start-Sleep -Milliseconds 300
        $alive = @($procs | Where-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue })
    } while ($alive.Count -gt 0 -and (Get-Date) -lt $deadline)
    if ($alive.Count -gt 0) {
        throw "nine-agent.exe (PID $($alive[0].ProcessId)) did not exit in time; aborting."
    }
    # Reuse the first captured command line, minus the exe path itself.
    $cmd = $procs[0].CommandLine
    if ($cmd) {
        $rest = $null
        foreach ($prefix in @('"' + $Exe + '"', $Exe)) {
            if ($cmd.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                $rest = $cmd.Substring($prefix.Length).Trim()
                break
            }
        }
        if ($rest) {
            # Split on whitespace, respecting double-quoted segments.
            $restartArgs = [regex]::Matches($rest, '"[^"]*"|\S+') |
                ForEach-Object { $_.Value.Trim('"') }
            Write-Host "Reusing previous arguments: $($restartArgs -join ' ')"
        } else {
            Write-Host "Previous command line did not start with the exe path; using defaults." -ForegroundColor Yellow
        }
    }
} else {
    Write-Host "No running nine-agent.exe found; using default arguments."
}

# --- 2. Build ---------------------------------------------------------------
if (-not $SkipBuild) {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
    Write-Host "Building release binary ..." -ForegroundColor Cyan
    & cargo build --workspace --release --manifest-path (Join-Path $Root 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) {
        if ($StrictBuild) { throw "cargo build failed (exit $LASTEXITCODE)" }
        # Old binary was already stopped; restart it so the agent is not left down.
        Write-Warning "cargo build failed (exit $LASTEXITCODE); restarting the previous binary instead."
    }
} else {
    Write-Host "Skipping build (-SkipBuild)."
}
if (-not (Test-Path $Exe)) { throw "Binary not found after build: $Exe" }
Write-Host "Binary updated: $((Get-Item $Exe).LastWriteTime)"

# --- 3. Restart -------------------------------------------------------------
Write-Host "Starting: $Exe $($restartArgs -join ' ')" -ForegroundColor Cyan
$proc = Start-Process -FilePath $Exe -ArgumentList $restartArgs -WorkingDirectory $Root -PassThru
Write-Host "Started PID $($proc.Id)"

# --- 4. Health check --------------------------------------------------------
$deadline = (Get-Date).AddSeconds($HealthTimeoutSec)
$ok = $false
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 2
    if ($proc.HasExited) { throw "nine-agent.exe exited early (code $($proc.ExitCode))" }
    try {
        $resp = Invoke-RestMethod -Uri $HealthUrl -TimeoutSec 3
        Write-Host "Health OK: $($resp | ConvertTo-Json -Compress)" -ForegroundColor Green
        $ok = $true
        break
    } catch {
        # Not up yet; keep polling.
    }
}
if (-not $ok) { throw "Health check timed out after ${HealthTimeoutSec}s at $HealthUrl" }
Write-Host "Restart complete." -ForegroundColor Green
