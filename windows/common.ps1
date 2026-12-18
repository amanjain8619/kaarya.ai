# Kaarya for Windows - shared helpers for install.ps1, set-keys.ps1 and start.ps1.
# Dot-source it: . "$PSScriptRoot\common.ps1"

$ErrorActionPreference = 'Continue'
$Repo      = Split-Path -Parent $PSScriptRoot
$DataDir   = Join-Path $env:LOCALAPPDATA 'Kaarya'
$KeyDir    = Join-Path $DataDir 'keys'
$LogDir    = Join-Path $DataDir 'logs'
$RunsDir   = Join-Path $LogDir 'runs'
# A short build folder: the Rust linker fails on paths longer than 260 characters.
# One per Windows user: two users sharing one would overwrite each other's
# tested build (and a running one cannot be replaced).
$BuildUser = ($env:USERNAME -replace '[^A-Za-z0-9]', '_')
$BuildDir  = Join-Path $env:SystemDrive ('kaarya-build-' + $BuildUser)
$VenvPy    = Join-Path $Repo '.venv\Scripts\python.exe'
$BrainExe  = Join-Path $Repo '.venv\Scripts\kaarya.exe'
$ClientExe = Join-Path $BuildDir 'release\kaarya-windows.exe'
$TestsOk   = Join-Path $DataDir 'safety-tests-passed.txt'
$TestSrc   = Join-Path $Repo 'clients\windows\tests\e2e_windows.rs'
$Port      = 8765
New-Item -ItemType Directory -Force -Path $DataDir, $KeyDir, $LogDir, $RunsDir | Out-Null
if (-not $script:Log) { $script:Log = Join-Path $LogDir ('kaarya-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log') }
# The client prints Hindi and other scripts in UTF-8: read it as UTF-8.
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch { }

function Say([string]$msg, [string]$color = 'Gray') {
    Write-Host $msg -ForegroundColor $color
    Add-Content -Path $script:Log -Value $msg -Encoding UTF8
}

function Step([string]$name, [bool]$ok, [string]$note = '') {
    if ($ok) { Say ("[ OK ] $name $note") 'Green' } else { Say ("[FAIL] $name $note") 'Red' }
}

# Runs a command line through cmd (keeps quoted paths intact); output goes to
# the screen and the log. A literal % must be written as %% in $cmdline.
function Run([string]$cmdline, [string]$workdir = $Repo) {
    Say "> $cmdline" 'DarkGray'
    $bat = Join-Path $env:TEMP ('kaarya-' + [guid]::NewGuid().ToString('N') + '.cmd')
    $body = "@echo off`r`ncd /d `"$workdir`"`r`n$cmdline 2>&1`r`nexit /b %ERRORLEVEL%`r`n"
    # UTF-8 without a BOM (the console is on code page 65001): a user folder
    # with letters outside ASCII must not turn into "?".
    [System.IO.File]::WriteAllText($bat, $body, (New-Object System.Text.UTF8Encoding($false)))
    & cmd.exe /d /c $bat | ForEach-Object {
        Write-Host $_
        Add-Content -Path $script:Log -Value $_ -Encoding UTF8
    }
    $code = $LASTEXITCODE
    Remove-Item $bat -ErrorAction SilentlyContinue
    return $code
}

function Refresh-Path {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
                [Environment]::GetEnvironmentVariable('Path', 'User')
    $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
    if ((Test-Path $cargoBin) -and ($env:Path -notlike "*$cargoBin*")) { $env:Path = "$cargoBin;$env:Path" }
}

function Port-Open([int]$p) {
    $c = New-Object System.Net.Sockets.TcpClient
    try { $c.Connect('127.0.0.1', $p); return $true } catch { return $false } finally { $c.Close() }
}

# The fingerprint of this build of the client and of its safety tests. start.ps1
# runs only a client whose fingerprint passed the safety tests in install.ps1.
function Build-Fingerprint {
    if (-not ((Test-Path $ClientExe) -and (Test-Path $TestSrc))) { return '' }
    return (Get-FileHash -Algorithm SHA256 $ClientExe).Hash + ' ' + (Get-FileHash -Algorithm SHA256 $TestSrc).Hash
}

# API keys are stored per Windows user, encrypted with Windows' own data
# protection (DPAPI): only this user on this PC can read them back. They are
# never written in plain text, shown or logged.
function Key-File([string]$name) { return (Join-Path $KeyDir "$name.dpapi") }

function Save-Key([string]$name, [System.Security.SecureString]$secure) {
    $secure | ConvertFrom-SecureString | Set-Content -Path (Key-File $name) -Encoding ASCII
}

function Read-Key([string]$name) {
    $f = Key-File $name
    if (-not (Test-Path $f)) { return $null }
    try {
        # The file ends with a line break, which ConvertTo-SecureString refuses: trim it.
        $secure = (Get-Content $f -Raw).Trim() | ConvertTo-SecureString
        $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
        try { return [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr) }
        finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr) }
    } catch { return $null }
}
