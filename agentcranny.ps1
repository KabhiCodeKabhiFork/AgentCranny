# agentCranny launcher for Windows (PowerShell 5.1+ or PowerShell 7). Same commands as ./agentcranny.
#   .\agentcranny.ps1            build what's missing, then start the gateway (same as `start`)
#   .\agentcranny.ps1 start      start (rebuilds if sources changed)
#   .\agentcranny.ps1 dev        backend + Vite dev server with hot reload (http://127.0.0.1:5173)
#   .\agentcranny.ps1 token      print the gateway token
#   .\agentcranny.ps1 agents     probe installed agent CLIs
#   .\agentcranny.ps1 login      log a provider CLI in (every logged-out agent, or one: login claude)
#   .\agentcranny.ps1 keys ...   create | list | revoke per-person API keys
#   .\agentcranny.ps1 build      force a release build of backend + dashboard
# From cmd.exe use agentcranny.cmd, which forwards here.
$ErrorActionPreference = "Stop"
$Root = $PSScriptRoot
$Bin = Join-Path $Root "backend\target\release\agentcranny.exe"
$Frontend = Join-Path $Root "frontend"
$cmd = if ($args.Count -gt 0) { $args[0] } else { "start" }
$rest = if ($args.Count -gt 1) { $args[1..($args.Count - 1)] } else { @() }

function Need($exe, $hint) {
  if (-not (Get-Command $exe -ErrorAction SilentlyContinue)) { throw "error: '$exe' is required ($hint)" }
}

# Native commands don't throw on failure; stop on a non-zero exit code.
function Check($what) {
  if ($LASTEXITCODE -ne 0) { throw "$what failed with exit code $LASTEXITCODE" }
}

function Build-Frontend {
  Need npm "install Node.js 18+"
  if (-not (Test-Path (Join-Path $Frontend "node_modules"))) { npm --prefix $Frontend install --no-fund --no-audit; Check "npm install" }
  npm --prefix $Frontend run build; Check "dashboard build"
}

function Build-Backend {
  Need cargo "install Rust from https://rustup.rs (MSVC toolchain + Visual Studio Build Tools)"
  cargo build --release --manifest-path (Join-Path $Root "backend\Cargo.toml"); Check "cargo build"
}

# True when $out is missing or any file under $dirs is newer than it.
function Stale($out, [string[]]$dirs) {
  if (-not (Test-Path $out)) { return $true }
  $t = (Get-Item $out).LastWriteTime
  foreach ($d in $dirs) {
    if (-not (Test-Path $d)) { continue }
    $newer = Get-ChildItem $d -Recurse -File -ErrorAction SilentlyContinue |
      Where-Object { $_.FullName -notmatch '\\node_modules\\' -and $_.LastWriteTime -gt $t } |
      Select-Object -First 1
    if ($newer) { return $true }
  }
  return $false
}

Set-Location $Root
switch ($cmd) {
  "build" { Build-Frontend; Build-Backend }
  "start" {
    if (Stale (Join-Path $Frontend "dist\index.html") @((Join-Path $Frontend "src"), (Join-Path $Frontend "index.html"))) { Build-Frontend }
    if (Stale $Bin @((Join-Path $Root "backend\src"), (Join-Path $Root "backend\migrations"), (Join-Path $Root "backend\Cargo.toml"))) { Build-Backend }
    & $Bin serve @rest
    exit $LASTEXITCODE
  }
  "dev" {
    Need cargo "install Rust"; Need npm "install Node.js"
    if (-not (Test-Path (Join-Path $Frontend "node_modules"))) { npm --prefix $Frontend install --no-fund --no-audit; Check "npm install" }
    $back = Start-Process cargo -ArgumentList (@("run", "--manifest-path", "backend\Cargo.toml", "--", "serve") + $rest) -NoNewWindow -PassThru
    try { & npm --prefix $Frontend run dev }
    finally {
      # Stop the backend and anything it started (cargo -> agentcranny -> agents).
      if (-not $back.HasExited) { & taskkill /PID $back.Id /T /F | Out-Null }
    }
  }
  { $_ -in "token", "agents", "login", "keys", "openapi" } {
    if (-not (Test-Path $Bin)) { Build-Backend }
    & $Bin $cmd @rest
    exit $LASTEXITCODE
  }
  { $_ -in "-h", "--help", "help" } {
    Get-Content $PSCommandPath | Select-Object -Skip 1 -First 9 | ForEach-Object { $_ -replace '^# ?', '' }
  }
  default { Write-Error "unknown command '$cmd' (try --help)"; exit 1 }
}
