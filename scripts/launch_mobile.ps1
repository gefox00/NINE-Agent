param(
    [string]$Workspace = "",
    [int]$DesktopPort = 9195,
    [int]$MobilePort = 9196,
    [int]$NineCorePort = 9191,
    [string]$Mode = "auto-edit",
    [string]$Token = "",
    [switch]$Restart,
    [switch]$OpenDesktop
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($Workspace)) {
    $Workspace = $Root
}

if ($Restart) {
    & (Join-Path $PSScriptRoot "stop_agents.ps1")
}

$launchParams = @{
    Workspace    = $Workspace
    WebPort      = $DesktopPort
    NineCorePort = $NineCorePort
    Mode         = $Mode
    MobilePort   = $MobilePort
    NoOpenWindow = (-not $OpenDesktop)
}
if (-not [string]::IsNullOrWhiteSpace($Token)) {
    $launchParams["MobileToken"] = $Token
}

& (Join-Path $PSScriptRoot "launch_web.ps1") @launchParams

# Display smartphone connection details & firewall hint
try {
    $info = Invoke-RestMethod -Uri "http://127.0.0.1:$DesktopPort/api/mobile/info" -TimeoutSec 3 -ErrorAction Stop
    Write-Host ""
    Write-Host "=== NINE-Agent Smartphone Access Ready ===" -ForegroundColor Cyan
    Write-Host "Desktop IDE : http://127.0.0.1:$DesktopPort"
    Write-Host "Mobile PWA  : $($info.mobile_url)"
    Write-Host "LAN IP:Port : $($info.lan_ip):$($info.port)"
    Write-Host "QR Code     : Open http://127.0.0.1:$DesktopPort and click [スマホ接続] to scan with your phone."
    Write-Host ""

    $fwRule = Get-NetFirewallRule -DisplayName "*NINE-Agent*" -ErrorAction SilentlyContinue | Where-Object { $_.Enabled -eq "True" }
    if (-not $fwRule) {
        Write-Host "[Firewall Note] If your smartphone cannot reach http://$($info.lan_ip):$($info.port), run PowerShell as Administrator once:" -ForegroundColor Yellow
        Write-Host "  New-NetFirewallRule -DisplayName 'NINE-Agent Mobile' -Direction Inbound -Protocol TCP -LocalPort $MobilePort -Profile Private -Action Allow"
    }
} catch {
    Write-Warning "Could not fetch /api/mobile/info from http://127.0.0.1:$DesktopPort : $_"
}
