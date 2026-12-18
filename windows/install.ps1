<#
  Kaarya for Windows - install
  ============================
  1. Checks the tools Kaarya is built with and offers to install the missing
     ones with winget: Python 3.12, Rust and the Visual Studio C++ Build Tools.
  2. Installs the brain (Python, in .venv inside this folder).
  3. Builds the Windows client (Rust; the first build takes 5-15 minutes).
  4. Runs the safety tests on this PC (about 1 minute, hands off the mouse and
     keyboard): screen capture, Esc twice, take-over, the overlay.
     Start-Kaarya refuses to run a client that has not passed them.
  5. Asks for your API keys (Set-Keys) and puts a Kaarya shortcut on the desktop.

  Run it from a normal (not administrator) window: double-click Install.cmd.
  Running it again later updates the build and is safe.
#>
[CmdletBinding()]
param(
    [switch]$Yes,          # install missing tools without asking
    [switch]$SkipKeys,
    [switch]$NoShortcut
)
$script:Log = Join-Path (Join-Path $env:LOCALAPPDATA 'Kaarya\logs') ('install-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
New-Item -ItemType Directory -Force -Path (Split-Path $script:Log) | Out-Null
. "$PSScriptRoot\common.ps1"

Say 'Kaarya for Windows - install' 'Cyan'
Say "Log: $script:Log" 'DarkGray'

# ---------------------------------------------------------------- 0. this PC
$os = Get-CimInstance Win32_OperatingSystem
Say ("Windows: {0} build {1}, {2}" -f $os.Caption, $os.BuildNumber, $env:PROCESSOR_ARCHITECTURE)
if ([int]$os.BuildNumber -lt 19041) {
    Say 'Kaarya needs Windows 10 version 2004 (build 19041) or newer for screen capture.' 'Red'; exit 1
}
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    Say 'Kaarya is built and tested for 64-bit Intel/AMD Windows (x64) only.' 'Yellow'
}
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if ($isAdmin) {
    Say 'This window runs as administrator. Close it and double-click Install.cmd normally:' 'Yellow'
    Say 'the Esc-twice stop does not see your keys in apps that run with other rights.' 'Yellow'
    exit 1
}

# ---------------------------------------------------------------- 1. tools
function Find-Python {
    foreach ($candidate in @('py -3.12', 'py -3.13', 'py -3.11', 'python')) {
        $bat = Join-Path $env:TEMP ('kaarya-' + [guid]::NewGuid().ToString('N') + '.cmd')
        $body = "@echo off`r`n$candidate -c `"import sys;print(sys.executable);print(sys.version_info[0]*100+sys.version_info[1])`" 2>nul`r`n"
        [System.IO.File]::WriteAllText($bat, $body, [System.Text.Encoding]::ASCII)
        $out = @(& cmd.exe /d /c $bat)
        $code = $LASTEXITCODE
        Remove-Item $bat -ErrorAction SilentlyContinue
        if ($code -eq 0 -and $out.Count -ge 2 -and ($out[1] -as [int]) -ge 311 -and ($out[1] -as [int]) -le 313 -and $out[0] -notlike '*WindowsApps*') {
            return $out[0].Trim()
        }
    }
    return $null
}
function Find-Msvc {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return $null }
    $path = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($path) { return $path } else { return $null }
}

Refresh-Path
$need = @()
# The C++ Build Tools go first: Rust's installer expects them and otherwise
# may offer Visual Studio Community instead.
if (-not (Find-Msvc)) {
    $need += @{ Name = 'Visual Studio C++ Build Tools (about 6 GB)'; Id = 'Microsoft.VisualStudio.2022.BuildTools';
                Extra = '--override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"' }
}
if (-not (Find-Python)) { $need += @{ Name = 'Python 3.12'; Id = 'Python.Python.3.12'; Extra = '' } }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $need += @{ Name = 'Rust (rustup)'; Id = 'Rustlang.Rustup'; Extra = '' } }
if ($need.Count -gt 0) {
    Say ''
    Say 'These tools are needed to build Kaarya and are not installed yet:' 'Yellow'
    $need | ForEach-Object { Say ("  - " + $_.Name) 'Yellow' }
    if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        Say 'winget is missing: install "App Installer" from the Microsoft Store, then run Install.cmd again.' 'Red'; exit 1
    }
    $go = $Yes
    if (-not $go) { $go = (Read-Host 'Install them now with winget? Windows may ask for permission. (Y/N)') -match '^[Yy]' }
    if (-not $go) { Say 'Install them yourself, then run Install.cmd again.' 'Yellow'; exit 1 }
    foreach ($t in $need) {
        Say ("Installing " + $t.Name + ' ...') 'Cyan'
        Run ("winget install --accept-source-agreements --accept-package-agreements -e --id " + $t.Id + ' ' + $t.Extra) $env:TEMP | Out-Null
    }
    Refresh-Path
    if (Get-Command rustup -ErrorAction SilentlyContinue) { Run 'rustup default stable' $env:TEMP | Out-Null }
}
$Python = Find-Python
$missing = @()
if (-not $Python) { $missing += 'Python 3.11 to 3.13' }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $missing += 'Rust' }
if (-not (Find-Msvc)) { $missing += 'Visual Studio C++ Build Tools' }
if ($missing.Count -gt 0) {
    Step 'Tools' $false ('missing: ' + ($missing -join ', '))
    Say 'If you just installed them, close this window, open a NEW one and run Install.cmd again.' 'Yellow'
    exit 1
}
Step 'Tools' $true "Python: $Python"

# ---------------------------------------------------------------- 2. brain
if (-not (Test-Path $VenvPy)) { Run """$Python"" -m venv .venv" | Out-Null }
$ok = (Run """$VenvPy"" -m pip install --disable-pip-version-check --quiet --upgrade pip") -eq 0
$ok = $ok -and ((Run """$VenvPy"" -m pip install --disable-pip-version-check --quiet -e .") -eq 0)
Step 'Brain (Python)' $ok
if (-not $ok) { Say "See the log: $script:Log" 'Red'; exit 1 }

# ---------------------------------------------------------------- 3. client
$env:CARGO_TARGET_DIR = $BuildDir
# The client needs Rust 1.88 or newer: an older Rust is updated first.
$rv = (& rustc --version 2>$null) -replace '^rustc (\d+)\.(\d+).*$', '$1.$2'
if ($rv -match '^\d+\.\d+$' -and [version]$rv -lt [version]'1.88' -and (Get-Command rustup -ErrorAction SilentlyContinue)) {
    Say "Rust $rv is too old for Kaarya; updating it." 'Cyan'
    Run 'rustup update stable' | Out-Null
}
Say 'Building the Windows client. The first build takes 5-15 minutes.' 'Cyan'
$ok = (Run 'cargo build --release --locked --manifest-path clients\Cargo.toml -p kaarya-windows --bins') -eq 0
$ok = $ok -and (Test-Path $ClientExe)
Step 'Client (Rust)' $ok
if (-not $ok) { Say "Build failed. See the log: $script:Log" 'Red'; exit 1 }

# ---------------------------------------------------------------- 4. safety tests
Remove-Item $TestsOk -ErrorAction SilentlyContinue
$ok = (Run 'cargo test --release --locked --manifest-path clients\Cargo.toml -p kaarya-windows --lib hooks') -eq 0
Step 'Talk-key tests' $ok
Say ''
Say 'Safety tests on this PC (about 1 minute). They open a small test window and type into it.' 'Cyan'
Say 'HANDS OFF the mouse and keyboard until they finish.' 'Cyan'
Start-Sleep -Seconds 3
$env:KAARYA_WINDOWS_E2E = '1'
$env:KAARYA_PYTHON = $VenvPy
$e2e = (Run 'cargo test --release --locked --manifest-path clients\Cargo.toml -p kaarya-windows --test e2e_windows -- --test-threads=1') -eq 0
Remove-Item Env:KAARYA_WINDOWS_E2E -ErrorAction SilentlyContinue
Step 'Safety tests' $e2e 'capture, UI Automation, Esc twice, take-over, overlay'
if (-not ($ok -and $e2e)) {
    Say 'A safety test failed, so Kaarya will not start. If you touched the mouse or keyboard, run Install.cmd again.' 'Red'
    exit 1
}
[System.IO.File]::WriteAllText($TestsOk, (Build-Fingerprint) + "`r`n", (New-Object System.Text.ASCIIEncoding))

# ---------------------------------------------------------------- 5. keys and shortcut
if (-not $SkipKeys) {
    if (-not ((Test-Path (Key-File 'anthropic')) -and (Test-Path (Key-File 'gemini')))) {
        & (Join-Path $PSScriptRoot 'set-keys.ps1')
    } else { Step 'API keys' $true 'already saved' }
}
if (-not $NoShortcut) {
    try {
        $shell = New-Object -ComObject WScript.Shell
        $lnk = $shell.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Desktop')) 'Kaarya.lnk'))
        $lnk.TargetPath = Join-Path $Repo 'Start-Kaarya.cmd'
        $lnk.WorkingDirectory = $Repo
        $lnk.Description = 'Kaarya - talk to your PC'
        $lnk.Save()
        Step 'Desktop shortcut' $true
    } catch { Step 'Desktop shortcut' $false $_.Exception.Message }
}
Say ''
Say 'Kaarya is installed. Start it with the Kaarya shortcut or Start-Kaarya.cmd.' 'Green'
