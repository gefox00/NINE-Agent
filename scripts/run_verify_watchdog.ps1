# SEPT-WATCHDOG-001 integrated runner (verification instance only).
#
# Pipeline: build (release) -> start verify Agent on 127.0.0.1:9197
#           -> health gate -> create session -> send initial prompt
#           -> sept_watchdog.ps1 (resume on incomplete/cancelled/persistence
#              failures, stop on approval/failed/error/stall/limits)
#           -> stop only the verify binary -> exit with watchdog's code.
#
# Safety: never touches the production Agent (9195), NINE-Core, or any
#         other workspace. The server is stopped only when the listening
#         process path contains this workspace's name.
#
# Usage:
#   .\scripts\run_verify_watchdog.ps1 -Prompt "...."
#   .\scripts\run_verify_watchdog.ps1 -Prompt "...." -SkipBuild -NoStopServer
#   .\scripts\run_verify_watchdog.ps1 -Prompt "...." -DryRun -MockEventsPath .\mock.json
#   .\scripts\run_verify_watchdog.ps1 -Prompt "...." -MaxResumes 8 -MaxMinutes 90
#
# Exit codes: 0 watchdog completed; 2 setup failure; 3 watchdog stopped
#             (approval/failed/error/limit); 5 resume failed; 6 max duration.
param(
    [Parameter(Mandatory = $true)]
    [string]$Prompt,
    [int]$Port = 9197,
    [int]$CorePort = 9191,
    [string]$NineCoreProfile = "BALANCED",
    [string]$Mode = "auto-edit",
    [string]$Token = "",
    [int]$MaxResumes = 8,
    [int]$MaxMinutes = 90,
    [int]$PollSeconds = 5,
    [int]$StallSeconds = 120,
    [string]$ResumeText = "前回の作業状態とチェックポイントを確認し、未完了の工程から再開してください。完了済みの処理を繰り返さず、元の作業範囲と承認条件を維持してください。全工程完了後、最終報告を出力してください。",
    [switch]$SkipBuild,
    [switch]$NoStopServer,
    [switch]$DryRun,
    [string]$MockEventsPath = "",
    [string]$LogPath = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Exe = Join-Path $Root "target\release\nine-agent.exe"
$Watchdog = Join-Path $PSScriptRoot "sept_watchdog.ps1"
$BaseUrl = "http://127.0.0.1:$Port"
$script:ServerPid = $null
$script:StartedServer = $false

function Write-Step([string]$Message) {
    Write-Host "[run_verify_watchdog] $Message"
}

function Test-Health([string]$Url) {
    try {
        $r = Invoke-WebRequest -Uri $Url -TimeoutSec 5 -UseBasicParsing -ErrorAction Stop
        return ($r.StatusCode -eq 200)
    } catch { return $false }
}

function Get-AuthHeaders {
    if ($Token) { return @{ Authorization = "Bearer $Token" } }
    return @{}
}

function Invoke-Api([string]$Method, [string]$Path, $Body = $null) {
    $params = @{
        Uri            = "$BaseUrl$Path"
        Method         = $Method
        TimeoutSec     = 10
        UseBasicParsing = $true
        Headers        = (Get-AuthHeaders)
    }
    if ($null -ne $Body) {
        $params.ContentType = "application/json"
        $params.Body = ($Body | ConvertTo-Json -Depth 6 -Compress)
    }
    return Invoke-WebRequest @params
}

function Stop-VerifyServer {
    if ($NoStopServer) { Write-Step "NoStopServer set; leaving server running."; return }
    $conn = Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $conn) { Write-Step "No listener on $Port; nothing to stop."; return }
    $p = Get-Process -Id $conn.OwningProcess -ErrorAction SilentlyContinue
    if ($p -and $p.Path -like "*$([System.IO.Path]::GetFileName($Root))*") {
        Stop-Process -Id $conn.OwningProcess -Force
        Write-Step "Stopped verify server PID $($conn.OwningProcess)."
    } else {
        Write-Step "Refusing to stop PID $($conn.OwningProcess) ($($p.Path)) - not this workspace's binary."
    }
}

try {
    # 1. Build (release) unless skipped.
    if (-not $SkipBuild) {
        Write-Step "Building release workspace..."
        $env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
        Push-Location $Root
        try {
            cargo build --release --workspace
            if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed (exit $LASTEXITCODE)" }
        } finally { Pop-Location }
    }
    if (-not (Test-Path $Exe)) { throw "Binary not found: $Exe" }
    if (-not (Test-Path $Watchdog)) { throw "Watchdog script not found: $Watchdog" }

    # 2. Start the verify Agent on $Port (skip if already healthy, or in DryRun).
    if ($DryRun) {
        Write-Step "DryRun: skipping server start."
    } elseif (Test-Health "$BaseUrl/health") {
        Write-Step "Verify Agent already healthy on $Port; reusing it."
    } else {
        Write-Step "Starting verify Agent on 127.0.0.1:$Port ..."
        $LogDir = Join-Path $Root "logs"
        New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
        $webArgs = @(
            "--workspace", $Root,
            "--mode", $Mode,
            "--api-base", "http://127.0.0.1:$CorePort/v1",
            "--nine-core-base", "http://127.0.0.1:$CorePort",
            "web",
            "--host", "127.0.0.1",
            "--port", "$Port"
        )
        if (-not [string]::IsNullOrWhiteSpace($Token)) { $webArgs += @("--token", $Token) }
        $proc = Start-Process -FilePath $Exe -ArgumentList $webArgs -WorkingDirectory $Root `
            -RedirectStandardOutput (Join-Path $LogDir "verify-web-$Port.out.log") `
            -RedirectStandardError (Join-Path $LogDir "verify-web-$Port.err.log") `
            -PassThru -WindowStyle Hidden
        $script:ServerPid = $proc.Id
        $script:StartedServer = $true
        $deadline = (Get-Date).AddSeconds(60)
        while (-not (Test-Health "$BaseUrl/health")) {
            if ((Get-Date) -gt $deadline) { throw "Verify Agent did not become healthy on $Port within 60s." }
            Start-Sleep -Seconds 2
        }
        Write-Step "Verify Agent healthy (PID $($proc.Id))."
    }

    # 3. Create a session and send the initial prompt (live mode only).
    $SessionId = ""
    if (-not $DryRun) {
        $r = Invoke-Api -Method POST -Path "/api/sessions"
        $SessionId = ($r.Content | ConvertFrom-Json).session_id
        if (-not $SessionId) { throw "Session creation returned no session_id." }
        Write-Step "Created session $SessionId; sending initial prompt."
        $query = "session_id=$([uri]::EscapeDataString($SessionId))"
        if ($Token) { $query += "&token=$([uri]::EscapeDataString($Token))" }
        $ws = [System.Net.WebSockets.ClientWebSocket]::new()
        $cts = [System.Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(10))
        try {
            $ws.ConnectAsync([Uri]"ws://127.0.0.1:$Port/ws?$query", $cts.Token).GetAwaiter().GetResult()
            $payload = @{ action = "send"; text = $Prompt; session_id = $SessionId } | ConvertTo-Json -Compress
            $bytes = [System.Text.Encoding]::UTF8.GetBytes($payload)
            $seg = [System.ArraySegment[byte]]::new($bytes)
            $ws.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $cts.Token).GetAwaiter().GetResult()
            Write-Step "Initial prompt sent."
        } finally {
            try { $ws.Dispose() } catch { }
            $cts.Dispose()
        }
    }

    # 4. Run the watchdog.
    Write-Step "Starting sept_watchdog.ps1 (maxResumes=$MaxResumes maxMinutes=$MaxMinutes)..."
    $wdArgs = @{
        Port         = $Port
        MaxResumes   = $MaxResumes
        MaxMinutes   = $MaxMinutes
        PollSeconds  = $PollSeconds
        StallSeconds = $StallSeconds
        ResumeText   = $ResumeText
    }
    if ($SessionId) { $wdArgs.SessionId = $SessionId }
    if ($Token) { $wdArgs.Token = $Token }
    if ($DryRun) {
        $wdArgs.DryRun = $true
        if ($MockEventsPath) { $wdArgs.MockEventsPath = $MockEventsPath }
    }
    if ($LogPath) { $wdArgs.LogPath = $LogPath }
    & $Watchdog @wdArgs
    $wdExit = $LASTEXITCODE
    Write-Step "Watchdog exited with code $wdExit."
    exit $wdExit
} catch {
    Write-Host "[run_verify_watchdog] ERROR: $($_.Exception.Message)" -ForegroundColor Red
    exit 2
} finally {
    if ($script:StartedServer) { Stop-VerifyServer }
}
