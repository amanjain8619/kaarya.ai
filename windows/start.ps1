<#
  Kaarya for Windows - start (Live mode)
  ======================================
  Gemini Live listens to you and answers on screen; Claude plans and does
  every click and keystroke; simple commands ("mute", "new tab", "open
  Notepad") run at once with no model.

  -Speak      Kaarya also answers aloud (use headphones).
  -NoNames    do not read the button names of the window in front.
  -Model      the Claude model that plans (default claude-sonnet-5-5).
  -LiveModel  the Gemini Live model (default: the brain's).
#>
[CmdletBinding()]
param(
    [switch]$Speak,
    [switch]$NoNames,
    [string]$Model = 'claude-sonnet-5-5',
    [string]$LiveModel = ''
)
. "$PSScriptRoot\common.ps1"
$Brain = "ws://127.0.0.1:$Port/v1/session"

# ---------------------------------------------------------------- checks
if (-not ((Test-Path $ClientExe) -and (Test-Path $BrainExe))) {
    Say 'Kaarya is not installed yet: double-click Install.cmd first.' 'Red'; exit 1
}
$fp = Build-Fingerprint
if (-not ((Test-Path $TestsOk) -and ((Get-Content $TestsOk -TotalCount 1) -eq $fp))) {
    Say 'This build of Kaarya has not passed its safety tests on this PC.' 'Red'
    Say 'Run Install.cmd again (it rebuilds and runs the tests; hands off the mouse and keyboard).' 'Red'
    exit 1
}
$env:ANTHROPIC_API_KEY = Read-Key 'anthropic'
$env:GEMINI_API_KEY = Read-Key 'gemini'
$missingKeys = @()
foreach ($k in @(@('anthropic', 'Anthropic', $env:ANTHROPIC_API_KEY), @('gemini', 'Gemini', $env:GEMINI_API_KEY))) {
    if ($k[2]) { continue }
    if (Test-Path (Key-File $k[0])) { $missingKeys += ($k[1] + ' (saved, but it cannot be read: save it again)') }
    else { $missingKeys += ($k[1] + ' (not saved)') }
}
if ($missingKeys.Count -gt 0) {
    Say ('API key missing: ' + ($missingKeys -join '; ')) 'Red'
    Say 'Double-click Set-Keys.cmd and paste the key again.' 'Red'
    exit 1
}

# An earlier Kaarya still open? End its client (only Kaarya's own program).
$earlier = @(Get-Process -Name 'kaarya-windows' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $ClientExe })
if ($earlier.Count -gt 0) {
    Say 'Ending an earlier Kaarya run that was still open.' 'Yellow'
    $earlier | Stop-Process -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 40 -and (Port-Open $Port); $i++) { Start-Sleep -Milliseconds 500 }
}
if (Port-Open $Port) { Say "Port $Port is in use by another program; close it and start again." 'Red'; exit 1 }

# ---------------------------------------------------------------- brain
# Hybrid Live mode: Gemini listens and replies, Claude does every action.
$env:KAARYA_LIVE_DELEGATE = '1'
if ($LiveModel) { $env:KAARYA_LIVE_PROVIDER = "gemini-live:$LiveModel" }
# Click by name: the planner gets the names and places of the front window's controls.
if ($NoNames) { Remove-Item Env:KAARYA_FRONT_ELEMENTS -ErrorAction SilentlyContinue } else { $env:KAARYA_FRONT_ELEMENTS = '1' }
# A spoken job like "open Brave, go to YouTube, search, play" needs several turns.
$env:KAARYA_MAX_TURNS = '24'
# Claude thinks before it writes, and thinking counts toward this limit.
$env:KAARYA_MAX_TOKENS = '2000'
# Less thinking per step: faster replies on simple steps.
if ($Model -like '*sonnet*' -or $Model -like '*opus*') { $env:KAARYA_ANTHROPIC_EFFORT = 'low' }
# Check a click against the newest screenshot only when the planned one is older than this.
$env:KAARYA_STALE_AFTER_S = '4'
$bout = Join-Path $LogDir 'brain-stdout.txt'
$berr = Join-Path $LogDir 'brain-stderr.txt'
$brainProc = Start-Process -FilePath $BrainExe -WorkingDirectory $Repo -NoNewWindow -PassThru `
    -RedirectStandardOutput $bout -RedirectStandardError $berr `
    -ArgumentList @('serve', '--provider', "anthropic:$Model", '--decider', 'local', '--stt', 'fake:search',
                    '--port', "$Port", '--runs-dir', "`"$RunsDir`"")
# (Start-Process joins the arguments with spaces and quotes none of them: a
# user folder such as C:\Users\First Last would split the path in two.)
# The brain has the keys now; this window does not need them any more.
Remove-Item Env:ANTHROPIC_API_KEY, Env:GEMINI_API_KEY -ErrorAction SilentlyContinue
$up = $false
for ($i = 0; $i -lt 120; $i++) {
    if ($brainProc.HasExited) { break }
    if (Port-Open $Port) { $up = $true; break }
    Start-Sleep -Milliseconds 500
}
function Stop-Brain {
    if ($brainProc -and -not $brainProc.HasExited) { & taskkill.exe /T /F /PID $brainProc.Id 2>$null | Out-Null }
}
if (-not $up) {
    Say "The brain did not start. See $berr" 'Red'
    if (Test-Path $berr) { Get-Content $berr -Tail 15 | ForEach-Object { Say $_ 'Red' } }
    Stop-Brain; exit 1
}

# ---------------------------------------------------------------- live
Say ''
Say '========================= KAARYA =========================' 'Magenta'
Say ' 1. Type DRIVE here and press Enter: that allows Kaarya to use your' 'Magenta'
Say '    mouse and keyboard for this run. Nothing else can answer for you.' 'Magenta'
Say ' 2. Then just talk: "open Notepad and type hello", "set volume to 30",' 'Magenta'
Say '    "in Excel put 1 to 10 in column B". Keep talking to add or correct.' 'Magenta'
if ($Speak) { Say ' 3. It answers aloud and on screen. Use headphones.' 'Magenta' }
else { Say ' 3. Its replies are written at the bottom of your screen.' 'Magenta' }
Say ' DOUBLE BEEP = it asks first (send, delete, pay...): tap Ctrl+Space to allow.' 'Magenta'
Say ' Moving the mouse or pressing a key takes over. Esc twice stops everything.' 'Magenta'
Say ' Your microphone and screen stream to Google (Gemini) while it runs, and' 'Magenta'
Say ' screenshots go to Anthropic (Claude): close mail, banking and password windows.' 'Magenta'
Say '==========================================================' 'Magenta'
$liveArgs = "--live --brain $Brain --mode drive"
if ($Speak) { $liveArgs += ' --speak' }
# The brain is stopped however the client ends, Ctrl+C included.
try { $code = Run """$ClientExe"" $liveArgs" } finally { Stop-Brain }
if ($code -eq 0) { Say 'Kaarya stopped.' 'Green' } else { Say "Kaarya stopped (exit $code). Log: $script:Log" 'Yellow' }
