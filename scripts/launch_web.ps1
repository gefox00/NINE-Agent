param(
    [string]$Workspace = "",
    [int]$WebPort = 9195,
    [int]$NineCorePort = 9191,
    [string]$NineCoreProfile = "BALANCED",
    [string]$Mode = "auto-edit",
    [string]$BindHost = "127.0.0.1",
    [string]$Token = "",
    [int]$MobilePort = 9196,
    [string]$MobileBindHost = "0.0.0.0",
    [string]$MobileToken = "",
    [switch]$NoMobile,
    [switch]$NoAutoStartCore,
    [switch]$NoOpenWindow,
    [switch]$BrowserTab
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($Workspace)) {
    $Workspace = (Get-Location).Path
}
$NineCoreRoot = Join-Path (Split-Path -Parent $Root) "NINE-Core"

# 1. Resolve nine-agent.exe (prefer release build, build if absent)
$Exe = Join-Path $Root "target\release\nine-agent.exe"
if (-not (Test-Path $Exe)) {
    $DebugExe = Join-Path $Root "target\debug\nine-agent.exe"
    if (Test-Path $DebugExe) {
        $Exe = $DebugExe
    } else {
        Write-Host "[NINE-Agent] Binary not found; building release first..."
        & (Join-Path $PSScriptRoot "build.ps1")
    }
}

# 2. Ensure Project NINE-Core inference server is running on 127.0.0.1:$NineCorePort
$CoreHealth = "http://127.0.0.1:$NineCorePort/health"
$coreUp = $false
try {
    $null = Invoke-RestMethod -Uri $CoreHealth -TimeoutSec 2 -ErrorAction Stop
    $coreUp = $true
} catch {}

if (-not $coreUp -and -not $NoAutoStartCore) {
    $CoreStart = Join-Path $NineCoreRoot "scripts\start_server.ps1"
    if (Test-Path $CoreStart) {
        Write-Host "[NINE-Agent] Starting NINE-Core inference backend (Profile=$NineCoreProfile, Port=$NineCorePort)..."
        & powershell -ExecutionPolicy Bypass -File $CoreStart -Profile $NineCoreProfile -Port $NineCorePort
    } else {
        Write-Warning "[NINE-Agent] NINE-Core start script not found at $CoreStart; continuing without auto-start."
    }
}

# 3. Start NINE-Agent embedded Axum Web IDE (+ synced Smartphone Server unless -NoMobile)
$WebUrl = "http://127.0.0.1:$WebPort"
$WebHealth = "$WebUrl/health"
$webUp = $false
try {
    $null = Invoke-RestMethod -Uri $WebHealth -TimeoutSec 2 -ErrorAction Stop
    $webUp = $true
} catch {}

if (-not $webUp) {
    $LogDir = Join-Path $Root "logs"
    New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

    $webArgs = @(
        "--workspace", $Workspace,
        "--mode", $Mode,
        "--api-base", "http://127.0.0.1:$NineCorePort/v1",
        "--nine-core-base", "http://127.0.0.1:$NineCorePort",
        "web",
        "--host", $BindHost,
        "--port", "$WebPort"
    )
    if (-not [string]::IsNullOrWhiteSpace($Token)) {
        $webArgs += @("--token", $Token)
    }
    if (-not $NoMobile -and $MobilePort -gt 0) {
        $webArgs += @("--mobile-port", "$MobilePort", "--mobile-host", $MobileBindHost)
        if (-not [string]::IsNullOrWhiteSpace($MobileToken)) {
            $webArgs += @("--mobile-token", $MobileToken)
        }
    }

    Write-Host "[NINE-Agent] Launching Web IDE on $WebUrl (MobilePort=$(if ($NoMobile) {'OFF'} else {$MobilePort}), Mode=$Mode)..."
    $proc = Start-Process -FilePath $Exe `
        -ArgumentList $webArgs `
        -WorkingDirectory $Workspace -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput (Join-Path $LogDir "nine_agent_web_stdout.log") `
        -RedirectStandardError (Join-Path $LogDir "nine_agent_web_stderr.log")
    Set-Content -Path (Join-Path $LogDir "nine_agent_web.pid") -Value $proc.Id

    for ($i = 0; $i -lt 30; $i++) {
        Start-Sleep -Milliseconds 200
        try {
            $null = Invoke-RestMethod -Uri $WebHealth -TimeoutSec 1 -ErrorAction Stop
            $webUp = $true
            break
        } catch {}
    }

    if ($webUp -and -not $NoMobile) {
        try {
            $minfo = Invoke-RestMethod -Uri "$WebUrl/api/mobile/info" -TimeoutSec 2 -ErrorAction Stop
            if ($minfo.enabled) {
                Write-Host "[NINE-Agent Mobile] Smartphone URL: $($minfo.mobile_url)"
            }
        } catch {}
    }
}

# 4. Open standalone desktop app window (Edge or Chrome --app mode)
if (-not $NoOpenWindow) {
    $edge = "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
    $chrome = "C:\Program Files\Google\Chrome\Application\chrome.exe"
    if (-not $BrowserTab -and (Test-Path $edge)) {
        Start-Process -FilePath $edge -ArgumentList @("--app=$WebUrl", "--window-size=1520,960")
    } elseif (-not $BrowserTab -and (Test-Path $chrome)) {
        Start-Process -FilePath $chrome -ArgumentList @("--app=$WebUrl", "--window-size=1520,960")
    } else {
        Start-Process $WebUrl
    }
}
