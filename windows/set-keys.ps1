<#
  Kaarya for Windows - save your API keys
  =======================================
  Asks for two keys and stores them encrypted for your Windows user only
  (Windows DPAPI). What you type is hidden, and the keys are never written in
  plain text, shown or logged.

    Anthropic key - Claude, the planner that clicks and types.
                    Get one at https://console.anthropic.com (paid, per use).
    Gemini key    - Gemini Live, which listens and replies (Live mode).
                    Get one at https://aistudio.google.com/apikey (free tier available).

  Press Enter on an empty line to keep a key that is already saved.
#>
[CmdletBinding()]
param()
. "$PSScriptRoot\common.ps1"

function Ask-Key([string]$name, [string]$label, [string]$where) {
    $have = Test-Path (Key-File $name)
    Say ''
    Say "$label" 'Cyan'
    Say "  Get it at: $where"
    if ($have) { Say '  A key is already saved. Press Enter to keep it, or paste a new one.' }
    $secure = Read-Host '  Paste the key (hidden) and press Enter' -AsSecureString
    if ($secure.Length -eq 0) {
        if ($have) { Say '  Kept the saved key.' 'Green' } else { Say '  Nothing saved.' 'Yellow' }
        return
    }
    if ($secure.Length -lt 20) { Say '  That looks too short for an API key; nothing saved. Run Set-Keys again.' 'Yellow'; return }
    Save-Key $name $secure
    Say '  Saved (encrypted for your Windows user).' 'Green'
}

Say 'Kaarya - API keys' 'Cyan'
Say 'The keys are stored in your Windows profile, encrypted; never inside the Kaarya folder.'
Ask-Key 'anthropic' 'Anthropic API key (Claude does the clicking and typing)' 'https://console.anthropic.com'
Ask-Key 'gemini' 'Gemini API key (Gemini Live listens and replies)' 'https://aistudio.google.com/apikey'
Say ''
$ready = (Test-Path (Key-File 'anthropic')) -and (Test-Path (Key-File 'gemini'))
if ($ready) { Say 'Both keys are saved. Start Kaarya with Start-Kaarya.cmd.' 'Green' }
else { Say 'Kaarya needs both keys. Run Set-Keys.cmd again to add the missing one.' 'Yellow' }
