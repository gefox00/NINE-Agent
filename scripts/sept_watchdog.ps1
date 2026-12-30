<#
.SYNOPSIS
    SEPT-WATCHDOG-001: external watchdog / resumer for a long-running
    NINE-Agent verification instance (default port 9197).

.DESCRIPTION
    Polls the verification Agent's HTTP event API and, when a turn ends
    incompletely (turn_incomplete / turn_cancelled / persistence_failed),
    stalls, or the server becomes unreachable, resumes the SAME session
    (POST /api/sessions/{id}/resume) and re-sends a fixed resume prompt
    over the WebSocket ({"action":"send", ...}).

    Safety:
      * Targets ONLY the verification instance (default 127.0.0.1:9197).
        It never touches the production Agent, NINE-Core, or the git tree.
      * Never auto-approves: approval_required stops the watchdog (exit 3).
      * Single-flight per session via a lock file; a second instance exits.
      * Bounded: -MaxResumes (default 8) and -MaxMinutes (default 90).
      * -DryRun performs no HTTP/WebSocket I/O; it replays a mock event
        file through the same decision logic for testing.

.PARAMETER Port
    Verification Agent HTTP port (default 9197).

.PARAMETER SessionId
    Existing session to watch. If omitted, a new session is created via
    POST /api/sessions (skipped in -DryRun).

.PARAMETER MaxResumes
    Maximum number of resume attempts (default 8).

.PARAMETER MaxMinutes
    Maximum total watch duration (default 90).

.PARAMETER PollSeconds
    Poll interval in seconds (default 5).

.PARAMETER StallSeconds
    No-progress threshold before a resume is attempted (default 120).

.PARAMETER ResumeText
    Prompt sent on resume. Defaults to a Japanese "continue from the
    previous state" instruction that preserves scope and approval rules.

.PARAMETER Token
    Bearer token for the verification Agent (also accepted via the
    NINE_AGENT_TOKEN environment variable). Sent as Authorization: Bearer
    and as ?token= on the WebSocket URL.

.PARAMETER DryRun
    Do not contact the server. Replay -MockEventsPath instead.

.PARAMETER MockEventsPath
    JSON file for -DryRun: an array of event objects, each with at least
    "type" and "seq" (e.g. [{"type":"turn_started","seq":1}, ...]).
    Events are fed one per poll cycle.

.PARAMETER LogPath
    Log file path. Defaults to .nine-agent/watchdog-<session>.log under
    the repository root (the script's parent directory).

.EXAMPLE
    .\scripts\sept_watchdog.ps1 -SessionId <id> -DryRun -MockEventsPath .\mock.json

.EXAMPLE
    .\scripts\sept_watchdog.ps1 -SessionId <id> -MaxResumes 8 -MaxMinutes 90
#>
[CmdletBinding()]
param(
    [int]$Port = 9197,
    [string]$SessionId = "",
    [int]$MaxResumes = 8,
    [int]$MaxMinutes = 90,
    [int]$PollSeconds = 5,
    [int]$StallSeconds = 120,
    [string]$ResumeText = "前回の作業状態とチェックポイントを確認し、未完了の工程から再開してください。完了済みの処理を繰り返さず、元の作業範囲と承認条件を維持してください。全工程完了後、最終報告を出力してください。",
    [string]$Token = "",
    [switch]$DryRun,
    [string]$MockEventsPath = "",
    [string]$LogPath = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
if (-not $Token) { $Token = $env:NINE_AGENT_TOKEN }
$BaseUrl = "http://127.0.0.1:$Port"

# ---------------------------------------------------------------- helpers
function Write-WatchLog {
    param([string]$Message)
    $line = "[{0}] {1}" -f (Get-Date -Format "yyyy-MM-dd HH:mm:ss"), $Message
    Write-Host $line
    if ($script:LogFile) {
        try { Add-Content -LiteralPath $script:LogFile -Value $line -Encoding UTF8 } catch { }
    }
}

function Get-AuthHeaders {
    if ($Token) { return @{ Authorization = "Bearer $Token" } }
    return @{}
}

function Invoke-Api {
    param([string]$Method, [string]$Path, [object]$Body = $null)
    $params = @{
        Uri         = "$BaseUrl$Path"
        Method      = $Method
        TimeoutSec  = 10
        UseBasicParsing = $true
        Headers     = (Get-AuthHeaders)
    }
    if ($null -ne $Body) {
        $params.ContentType = "application/json"
        $params.Body = ($Body | ConvertTo-Json -Depth 6 -Compress)
    }
    return Invoke-WebRequest @params
}

function Test-Health {
    try {
        $r = Invoke-WebRequest -Uri "$BaseUrl/health" -TimeoutSec 5 -UseBasicParsing
        return ($r.StatusCode -eq 200)
    } catch { return $false }
}

function Send-ResumeViaWs {
    param([string]$Text, [string]$Sid)
    $query = "session_id=$([uri]::EscapeDataString($Sid))"
    if ($Token) { $query += "&token=$([uri]::EscapeDataString($Token))" }
    $uri = "ws://127.0.0.1:$Port/ws?$query"
    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    try {
        $cts = New-Object System.Threading.CancellationTokenSource
        $cts.CancelAfter(10000)
        $ws.ConnectAsync([uri]$uri, $cts.Token).GetAwaiter().GetResult()
        $payload = @{ action = "send"; text = $Text; session_id = $Sid } | ConvertTo-Json -Compress
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($payload)
        $seg = New-Object System.ArraySegment[byte] -ArgumentList @(,$bytes)
        $sendCts = New-Object System.Threading.CancellationTokenSource
        $sendCts.CancelAfter(10000)
        $ws.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $sendCts.Token).GetAwaiter().GetResult()
        Write-WatchLog "WS resume sent to session $Sid"
        return $true
    } catch {
        Write-WatchLog "WS resume FAILED for session ${Sid}: $($_.Exception.Message)"
        return $false
    } finally {
        try { $ws.Dispose() } catch { }
    }
}

function Do-Resume {
    param([string]$Reason)
    $script:ResumeCount++
    if ($script:ResumeCount -gt $MaxResumes) {
        Write-WatchLog "Resume budget exhausted ($MaxResumes). Stopping."
        return $false
    }
    Write-WatchLog "Resume #$($script:ResumeCount)/$MaxResumes ($Reason)"
    if (-not $DryRun) {
        try {
            $r = Invoke-Api -Method POST -Path "/api/sessions/$($script:SessionId)/resume"
            Write-WatchLog "POST /api/sessions/$($script:SessionId)/resume -> HTTP $($r.StatusCode)"
        } catch {
            Write-WatchLog "Resume POST failed: $($_.Exception.Message)"
            return $false
        }
        if (-not (Send-ResumeViaWs -Text $ResumeText -Sid $script:SessionId)) {
            return $false
        }
    } else {
        Write-WatchLog "[DryRun] would POST /api/sessions/$($script:SessionId)/resume and WS-send resume prompt"
    }
    $script:LastProgress = Get-Date
    return $true
}

# ---------------------------------------------------------------- setup
if ($DryRun -and -not $MockEventsPath) {
    Write-Host "ERROR: -DryRun requires -MockEventsPath" -ForegroundColor Red
    exit 2
}
if ($DryRun -and -not (Test-Path -LiteralPath $MockEventsPath)) {
    Write-Host "ERROR: mock events file not found: $MockEventsPath" -ForegroundColor Red
    exit 2
}

$script:ResumeCount = 0
$script:LastProgress = Get-Date
$script:LastSeq = 0
$script:UnreachableSince = $null

if (-not $SessionId) {
    if ($DryRun) {
        $SessionId = "dryrun-session"
        Write-WatchLog "[DryRun] no -SessionId given; using '$SessionId' (no session created)"
    } else {
        try {
            $r = Invoke-Api -Method POST -Path "/api/sessions"
            $SessionId = ($r.Content | ConvertFrom-Json).session_id
            Write-WatchLog "Created session $SessionId"
        } catch {
            Write-Host "ERROR: failed to create session: $($_.Exception.Message)" -ForegroundColor Red
            exit 2
        }
    }
}
$script:SessionId = $SessionId

if (-not $LogPath) {
    $logDir = Join-Path $Root ".nine-agent"
    if (-not (Test-Path -LiteralPath $logDir)) { New-Item -ItemType Directory -Path $logDir -Force | Out-Null }
    $LogPath = Join-Path $logDir "watchdog-$SessionId.log"
}
$script:LogFile = $LogPath
Write-WatchLog "SEPT-WATCHDOG-001 started (port=$Port session=$SessionId maxResumes=$MaxResumes maxMinutes=$MaxMinutes poll=${PollSeconds}s stall=${StallSeconds}s dryRun=$DryRun)"

# Single-flight lock per session (prevents duplicate watchers / duplicate sends).
$lockDir = Join-Path $Root ".nine-agent"
if (-not (Test-Path -LiteralPath $lockDir)) { New-Item -ItemType Directory -Path $lockDir -Force | Out-Null }
$lockPath = Join-Path $lockDir "watchdog-$SessionId.lock"
if (Test-Path -LiteralPath $lockPath) {
    $ownerPid = $null
    try { $ownerPid = [int](Get-Content -LiteralPath $lockPath -Raw).Trim() } catch { }
    if ($ownerPid -and (Get-Process -Id $ownerPid -ErrorAction SilentlyContinue)) {
        Write-WatchLog "Another watchdog (PID $ownerPid) already owns session $SessionId. Exiting."
        exit 2
    }
    Write-WatchLog "Removing stale lock file (owner PID $ownerPid not running)."
    Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
}
Set-Content -LiteralPath $lockPath -Value $PID -Encoding ASCII

$deadline = (Get-Date).AddMinutes($MaxMinutes)
$mockEvents = @()
$mockIndex = 0
if ($DryRun) {
    $mockEvents = @(Get-Content -LiteralPath $MockEventsPath -Raw | ConvertFrom-Json)
    Write-WatchLog "[DryRun] loaded $($mockEvents.Count) mock events from $MockEventsPath"
}

try {
    while ((Get-Date) -lt $deadline) {
        $events = @()
        if ($DryRun) {
            if ($mockIndex -lt $mockEvents.Count) {
                $events = @($mockEvents[$mockIndex]); $mockIndex++
            } else {
                Write-WatchLog "[DryRun] mock events exhausted; stopping."
                break
            }
        } else {
            if (-not (Test-Health)) {
                if (-not $script:UnreachableSince) { $script:UnreachableSince = Get-Date }
                $downFor = ((Get-Date) - $script:UnreachableSince).TotalSeconds
                Write-WatchLog "Server unreachable ($([int]$downFor)s)"
                if ($downFor -ge $StallSeconds) {
                    if (Do-Resume -Reason "server unreachable for $([int]$downFor)s") {
                        $script:UnreachableSince = $null
                    } else { exit 5 }
                }
                Start-Sleep -Seconds $PollSeconds
                continue
            }
            $script:UnreachableSince = $null
            try {
                $r = Invoke-Api -Method GET -Path "/api/sessions/$SessionId/events?since=$($script:LastSeq)"
                $data = $r.Content | ConvertFrom-Json
                if ($data.resync_required) {
                    Write-WatchLog "resync_required (missed_from_seq=$($data.missed_from_seq)); resetting cursor to latest_seq=$($data.latest_seq)"
                    $script:LastSeq = [int64]$data.latest_seq
                }
                $events = @($data.events)
                if ($data.latest_seq) { $script:LastSeq = [int64]$data.latest_seq }
            } catch {
                Write-WatchLog "Event poll failed: $($_.Exception.Message)"
                Start-Sleep -Seconds $PollSeconds
                continue
            }
        }

        foreach ($ev in $events) {
            $t = [string]$ev.type
            if ($ev.seq) { $script:LastSeq = [int64]$ev.seq }
            Write-WatchLog "event seq=$($ev.seq) type=$t"
            switch ($t) {
                "turn_completed" {
                    Write-WatchLog "turn_completed: task finished successfully."
                    exit 0
                }
                "approval_required" {
                    Write-WatchLog "approval_required (request_id=$($ev.request_id) tool=$($ev.tool_name)): stopping; human approval required, never auto-approved."
                    exit 3
                }
                { $_ -in @("turn_incomplete", "turn_cancelled", "persistence_failed") } {
                    Write-WatchLog "$t detected: attempting resume."
                    if (-not (Do-Resume -Reason $t)) { exit 5 }
                }
                default {
                    # Telemetry / session bookkeeping events are not turn
                    # progress: they fire on a timer even when the turn is
                    # stalled, so counting them would suppress stall
                    # detection forever (verified live 2026-12-27).
                    if ($t -notin @("telemetry_updated", "session_updated")) {
                        $script:LastProgress = Get-Date
                    }
                }
            }
        }

        if (-not $DryRun) {
            $idle = ((Get-Date) - $script:LastProgress).TotalSeconds
            if ($idle -ge $StallSeconds) {
                Write-WatchLog "Stall detected: no progress for $([int]$idle)s"
                if (-not (Do-Resume -Reason "stall $([int]$idle)s")) { exit 5 }
            }
        }
        Start-Sleep -Seconds $PollSeconds
    }
    Write-WatchLog "Max watch duration ($MaxMinutes min) reached. Stopping."
    exit 6
} finally {
    Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
}
