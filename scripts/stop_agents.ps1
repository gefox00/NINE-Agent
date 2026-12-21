$Root = Split-Path -Parent $PSScriptRoot
$PidFile = Join-Path $Root "logs\nine_agent_web.pid"

$stopped = $false
if (Test-Path $PidFile) {
    $pidVal = (Get-Content $PidFile -ErrorAction SilentlyContinue | Select-Object -First 1).Trim()
    if ($pidVal) {
        $p = Get-Process -Id $pidVal -ErrorAction SilentlyContinue
        if ($p) {
            Write-Host "[NINE-Agent] Stopping PID $pidVal..."
            Stop-Process -Id $pidVal -Force -ErrorAction SilentlyContinue
            $stopped = $true
        }
    }
    Remove-Item $PidFile -Force -ErrorAction SilentlyContinue
}

Get-Process -Name "nine-agent" -ErrorAction SilentlyContinue | ForEach-Object {
    Write-Host "[NINE-Agent] Stopping remaining nine-agent.exe (PID $($_.Id))..."
    Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
    $stopped = $true
}

if ($stopped) {
    Start-Sleep -Milliseconds 400
    Write-Host "[NINE-Agent] Stopped cleanly (NINE-Core inference engine untouched)."
} else {
    Write-Host "[NINE-Agent] No running nine-agent.exe found."
}
