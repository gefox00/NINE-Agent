# Interactive verification for the sept-verify-state branch.
# Usage: .\scripts\verify_interactive.ps1 [-Port 9197] [-CorePort 9191] [-NonInteractive]
# Non-interactive mode runs the safe checks (1-6, 9) and exits with a summary code.
param(
    [int]$Port = 9197,
    [int]$CorePort = 9191,
    [switch]$NonInteractive
)
$ErrorActionPreference = "Continue"
$Root = Split-Path -Parent $PSScriptRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
$Exe = Join-Path $Root "target\release\nine-agent.exe"
$Results = @()

function Record($Name, $Ok, $Detail) {
    $script:Results += [pscustomobject]@{ Check = $Name; Pass = [bool]$Ok; Detail = $Detail }
    $mark = if ($Ok) { "[PASS]" } else { "[FAIL]" }
    Write-Host "$mark $Name -- $Detail"
}

function Check-Health($Label, $Url) {
    try {
        $r = Invoke-WebRequest -Uri $Url -TimeoutSec 5 -UseBasicParsing
        Record $Label ($r.StatusCode -eq 200) "HTTP $($r.StatusCode) $Url"
    } catch {
        Record $Label $false "$Url : $($_.Exception.Message)"
    }
}

function Check-Process($Label, $PortNum) {
    $conn = Get-NetTCPConnection -State Listen -LocalPort $PortNum -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $conn) { Record $Label $false "no listener on $PortNum"; return }
    $p = Get-Process -Id $conn.OwningProcess -ErrorAction SilentlyContinue
    Record $Label $true "PID $($conn.OwningProcess) $($p.Path)"
}

function Check-Git {
    $branch = (git -C $Root branch --show-current 2>$null).Trim()
    $head = (git -C $Root rev-parse --short HEAD 2>$null).Trim()
    $dirty = (git -C $Root status --porcelain 2>$null | Measure-Object).Count
    Record "git branch/HEAD" ($branch -eq "sept-verify-state") "branch=$branch HEAD=$head dirty_entries=$dirty"
}

function Check-Doctor {
    if (-not (Test-Path $Exe)) { Record "doctor" $false "binary missing: $Exe"; return }
    $out = & $Exe --workspace $Root doctor 2>&1 | Out-String
    $ok = ($LASTEXITCODE -eq 0) -and ($out -match "NINE-Agent.*Environment Doctor")
    Record "doctor" $ok "exit=$LASTEXITCODE"
}

function Check-Tools {
    if (-not (Test-Path $Exe)) { Record "tools list" $false "binary missing"; return }
    $out = & $Exe --workspace $Root tools 2>&1 | Out-String
    $count = ([regex]::Matches($out, "^\S+\s+\[[^\]]+\]", "Multiline")).Count
    Record "tools list" ($LASTEXITCODE -eq 0 -and $count -gt 0) "exit=$LASTEXITCODE entries~$count"
}

function Check-ReasoningParse {
    & $Exe --workspace $Root --reasoning-effort bogus exec "ping" *> $null
    $badRejected = ($LASTEXITCODE -ne 0)
    $help = & $Exe --workspace $Root --reasoning-effort default exec --help 2>&1 | Out-String
    $helpOk = ($LASTEXITCODE -eq 0) -and ($help -match "possible values: default, none, off")
    Record "reasoning-effort parse (default/none/off)" ($badRejected -and $helpOk) "bogus_rejected=$badRejected help_lists_aliases=$helpOk"
}

function Check-ReasoningLive {
    foreach ($effort in @("default", "none", "off")) {
        $out = & $Exe --workspace $Root --reasoning-effort $effort --mode suggest exec "Reply with exactly: OK" 2>&1 | Out-String
        Record "live reasoning-effort=$effort" ($LASTEXITCODE -eq 0 -and $out -match "OK") "exit=$LASTEXITCODE"
    }
}

function Check-CargoCli {
    Push-Location $Root
    try {
        cargo test -p nine-cli *> $null
        $t = $LASTEXITCODE
        cargo fmt --all -- --check *> $null
        $f = $LASTEXITCODE
        cargo clippy -p nine-cli --all-targets -- -D warnings *> $null
        $c = $LASTEXITCODE
        Record "cargo test/fmt/clippy (nine-cli)" ($t -eq 0 -and $f -eq 0 -and $c -eq 0) "test=$t fmt=$f clippy=$c"
    } finally { Pop-Location }
}

function Check-Sessions {
    if (-not (Test-Path $Exe)) { Record "sessions list" $false "binary missing"; return }
    $out = & $Exe --workspace $Root sessions 2>&1 | Out-String
    Record "sessions list" ($LASTEXITCODE -eq 0) "exit=$LASTEXITCODE"
}

function Open-Ui { Start-Process "http://127.0.0.1:$Port" }

function Stop-VerifyServer {
    $conn = Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $conn) { Write-Host "No listener on $Port."; return }
    $p = Get-Process -Id $conn.OwningProcess -ErrorAction SilentlyContinue
    if ($p.Path -like "*NINE-Agent-SEPT-VERIFY*") {
        Stop-Process -Id $conn.OwningProcess -Force
        Write-Host "Stopped verify server PID $($conn.OwningProcess)."
    } else {
        Write-Host "Refusing to stop PID $($conn.OwningProcess) ($($p.Path)) - not the verify binary."
    }
}

function Show-Summary {
    $pass = @($script:Results | Where-Object { $_.Pass }).Count
    $fail = @($script:Results | Where-Object { -not $_.Pass }).Count
    Write-Host "`n=== Summary: $pass / $($script:Results.Count) passed ==="
    $script:Results | Format-Table -AutoSize | Out-String | Write-Host
    return $fail -eq 0
}

if ($NonInteractive) {
    Check-Health "verify web health" "http://127.0.0.1:$Port/health"
    Check-Health "NINE-Core health" "http://127.0.0.1:$CorePort/health"
    Check-Process "verify web listener" $Port
    Check-Process "NINE-Core listener" $CorePort
    Check-Git
    Check-Doctor
    Check-Tools
    Check-ReasoningParse
    Check-Sessions
    if (Show-Summary) { exit 0 } else { exit 1 }
}

Write-Host "NINE-Agent sept-verify-state interactive verification"
Write-Host "Root: $Root  Verify port: $Port  Core port: $CorePort`n"
while ($true) {
    Write-Host " 1  Health checks (verify web + NINE-Core)"
    Write-Host " 2  Listener / process checks"
    Write-Host " 3  Git branch / HEAD / dirty state"
    Write-Host " 4  doctor"
    Write-Host " 5  tools list"
    Write-Host " 6  reasoning-effort parse (default/none/off, no network)"
    Write-Host " 7  reasoning-effort LIVE via NINE-Core (default/none/off)"
    Write-Host " 8  cargo test/fmt/clippy (nine-cli)"
    Write-Host " 9  sessions list"
    Write-Host " 10 Open Web UI in browser"
    Write-Host " 11 Stop verify server (only the SEPT-VERIFY binary)"
    Write-Host " 12 Run all safe checks (1-6, 9)"
    Write-Host " 0  Exit"
    $choice = Read-Host "Select"
    switch ($choice) {
        "1" { Check-Health "verify web health" "http://127.0.0.1:$Port/health"; Check-Health "NINE-Core health" "http://127.0.0.1:$CorePort/health" }
        "2" { Check-Process "verify web listener" $Port; Check-Process "NINE-Core listener" $CorePort }
        "3" { Check-Git }
        "4" { Check-Doctor }
        "5" { Check-Tools }
        "6" { Check-ReasoningParse }
        "7" { Check-ReasoningLive }
        "8" { Check-CargoCli }
        "9" { Check-Sessions }
        "10" { Open-Ui }
        "11" { Stop-VerifyServer }
        "12" { Check-Health "verify web health" "http://127.0.0.1:$Port/health"; Check-Health "NINE-Core health" "http://127.0.0.1:$CorePort/health"; Check-Process "verify web listener" $Port; Check-Process "NINE-Core listener" $CorePort; Check-Git; Check-Doctor; Check-Tools; Check-ReasoningParse; Check-Sessions }
        "0" { Show-Summary | Out-Null; break }
        default { Write-Host "Unknown choice: $choice" }
    }
    Write-Host ""
}
