param(
    [int]$Port = 18080
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Dir = Join-Path $Root "docker\searxng"
$Settings = Join-Path $Dir "settings.yml"
$Example = Join-Path $Dir "settings.yml.example"

if (-not (Test-Path $Settings)) {
    $bytes = New-Object byte[] 32
    [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $secret = -join ($bytes | ForEach-Object { $_.ToString("x2") })
    $tpl = Get-Content -Path $Example -Raw
    $tpl = $tpl -replace "REPLACE_WITH_RANDOM_HEX_SECRET", $secret
    Set-Content -Path $Settings -Value $tpl -NoNewline -Encoding UTF8
    Write-Host "[SearXNG] Generated local settings.yml with random secret_key (gitignored)."
}

Push-Location $Dir
try {
    docker compose up -d
} finally {
    Pop-Location
}

$healthUrl = "http://127.0.0.1:$Port/healthz"
for ($i = 0; $i -lt 20; $i++) {
    Start-Sleep -Milliseconds 400
    try {
        $r = Invoke-WebRequest -Uri $healthUrl -TimeoutSec 2 -ErrorAction Stop
        if ($r.StatusCode -eq 200) {
            Write-Host "[SearXNG] Ready on http://127.0.0.1:$Port (HTTP, JSON enabled, loopback only)"
            exit 0
        }
    } catch {}
}

# Fallback check for WSL2 networkingMode=mirrored hosts where Docker bridge loopback is isolated
for ($i = 0; $i -lt 10; $i++) {
    $inner = docker exec nine-searxng python3 -c "import urllib.request; print(urllib.request.urlopen('http://127.0.0.1:8080/healthz', timeout=2).read().decode())" 2>$null
    if ($LASTEXITCODE -eq 0 -and ($inner -match "OK")) {
        Write-Host "[SearXNG] Ready inside container 'nine-searxng' (WSL2 mirrored mode; NINE-Agent auto-uses docker exec transport)"
        exit 0
    }
    Start-Sleep -Milliseconds 500
}
Write-Warning "[SearXNG] Container started, waiting for healthz timed out on $healthUrl and docker exec"
exit 1
