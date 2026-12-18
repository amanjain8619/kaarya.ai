# Kaarya

**Talk to your Windows PC, and it does the work.**

Kaarya (Hindi for *work, task*) is a voice-and-screen assistant for Windows.
You speak normally ("open Excel and put 1 to 10 in column B", "play the next
video", "zip this file and attach it to a new mail"), and it sees your screen,
moves the mouse, types and clicks for you, while writing what it is doing at
the top of the screen. You keep talking while it works: add to a job, correct
it, or stop it.

> **Early version (0.1).** It works, but it still makes mistakes and can be
> slow on long jobs. Watch it while it works, and keep it away from anything
> you cannot undo. Please report problems under
> [Issues](https://github.com/amanjain8619/kaarya.ai/issues).

## What it can do

- **Instant commands, no AI needed:** volume ("set volume to 30", "mute"),
  windows ("maximize", "snap left", "switch to Brave", "show running apps"),
  browser ("new tab", "third tab", "go back"), YouTube ("pause", "captions",
  "faster", "skip ahead"), File Explorer ("new folder", "rename this"),
  PowerPoint ("next slide", "start the slideshow"), Excel ("new sheet"),
  "open Notepad", "open Downloads", "open YouTube", "open Device Manager".
- **Multi-step jobs** in any app, planned by Claude: forms, settings, files,
  web pages, mail drafts, spreadsheets.
- **Knows 36 apps the way an expert does:** shortcuts and shortest paths for
  Excel (formulas included), Word, PowerPoint, Outlook, OneNote, Teams, Google
  Sheets, Docs, Slides, Meet and Calendar, Gmail, WhatsApp Web, Slack, Zoom,
  Photoshop, Canva, Paint, PDF readers, Premiere Pro, DaVinci Resolve, CapCut,
  Clipchamp, Audacity, VLC, Spotify, TallyPrime, Notion, File Explorer, Task
  Manager and more.
- **Draws on your screen** to show you where something is: circles, arrows,
  labels, a grid.
- **Clicks by name:** it reads the names of the buttons in the window in front
  (Windows UI Automation), so it does not have to guess from pixels.

## How it works

```
 your voice ──► Gemini Live ──────► listens, understands, replies on screen
                   │ hands over each job
                   ▼
              Kaarya brain (Python, on your PC)
                   │
     ┌─────────────┴───────────────┐
     ▼                             ▼
 instant commands               Claude (planner)
 (no AI, at once)               plans each step from a screenshot
     │                             │ and the window's button names
     └─────────────┬───────────────┘
                   ▼
      Kaarya client (Rust, on your PC)
      captures the screen, moves the mouse, types, draws the overlay,
      watches for Esc twice and for you taking over
```

## What you need

- **Windows 10 (version 2004 or newer) or Windows 11**, 64-bit (x64).
- A **microphone**.
- About **10 GB of free disk** for the build tools (Python, Rust and the
  Visual Studio C++ Build Tools; the installer offers to install them).
- Two API keys:
  - **Anthropic** (Claude, the planner): [console.anthropic.com](https://console.anthropic.com).
    Paid per use.
  - **Google Gemini** (Gemini Live, the listener):
    [aistudio.google.com/apikey](https://aistudio.google.com/apikey).
    Has a free tier.

## Install

1. **Get the code.** Either click the green **Code** button on this page,
   then **Download ZIP**, and extract it to a short path such as
   `C:\Kaarya` (before extracting, right-click the zip, **Properties**, tick
   **Unblock**, OK), or, with Git:
   ```
   git clone https://github.com/amanjain8619/kaarya.ai C:\Kaarya
   ```
2. **Double-click `Install.cmd`** in that folder (from a normal window, not
   as administrator). It:
   - offers to install Python 3.12, Rust and the Visual Studio C++ Build Tools
     with winget, if they are missing (Windows may ask for permission; if it
     installs anything, close the window and double-click `Install.cmd` again);
   - installs the brain and builds the client (the first build takes 5 to 15
     minutes);
   - runs Kaarya's **safety tests** on your PC (about a minute: keep your
     hands off the mouse and keyboard). Kaarya refuses to start a build that
     has not passed them;
   - asks for your two API keys and puts a **Kaarya** shortcut on the desktop.

To change your keys later, double-click `Set-Keys.cmd`. They are stored in
your Windows profile, encrypted so that only your Windows user can read them;
they are never written into the Kaarya folder, shown or logged.

## Use

1. Close windows you don't want seen: mail, banking, passwords.
2. Double-click the **Kaarya** shortcut (or `Start-Kaarya.cmd`).
   `Start-Kaarya-Voice.cmd` also answers aloud (use headphones).
3. Type **`DRIVE`** in the Kaarya window and press Enter. This allows it to
   use your mouse and keyboard for this run; nothing else can answer for you.
4. **Just talk.** Its answers appear at the bottom of the screen, and a pill
   at the top shows what it is doing.

| You want to | Do this |
|---|---|
| Stop everything | Press **Esc twice** quickly |
| Take over for a moment | Move the mouse or press a key |
| Allow a step it asks about (double beep) | Tap **Ctrl+Space** within 15 seconds |
| Change a job | Just say the correction ("no, the second one") |
| Clear its drawings | Say "clear the drawings" |

It asks before the risky steps it can recognise: sending (a Send button, Enter
in a chat app's message box, Ctrl+Enter), deleting, paying, or pressing Enter
when it cannot tell what has the keyboard. It is a safety net, not a
guarantee: watch it, and press Esc twice to stop it at any moment.

## Privacy and safety

- While it runs, your **microphone and screen stream to Google** (Gemini
  Live), and **screenshots, window titles and button names go to Anthropic**
  (Claude). Both are needed for it to work. Close private windows first.
- **Don't use it on a work laptop** or any PC where your employer's security
  software or policies forbid tools that control the mouse and keyboard.
- It works only after you type DRIVE, stops on Esc twice, and gives way the
  moment you touch the mouse or keyboard.
- Logs of each run stay on your PC in `%LOCALAPPDATA%\Kaarya\logs`. They can
  contain window titles and what you said: don't share them publicly.

## Update

Download the new version (or `git pull` in the folder), then double-click
`Install.cmd` again. It rebuilds and runs the safety tests again.

## Uninstall

Delete the Kaarya folder, `C:\kaarya-build-<your user name>`, `%LOCALAPPDATA%\Kaarya` (keys
and logs) and the desktop shortcut.

## Troubleshooting

- **"has not passed its safety tests"**: run `Install.cmd` again, hands off
  the mouse and keyboard during the tests.
- **Nothing happens after you speak**: check the microphone is the Windows
  default input, then look at the newest log in `%LOCALAPPDATA%\Kaarya\logs`.
- **"API key missing"**: double-click `Set-Keys.cmd`.
- **"Port 8765 is in use"**: an earlier run is still open; close its window.
- **It gets stuck**: press Esc twice. If the window does not respond, close
  it; `Start-Kaarya.cmd` ends any earlier run when it starts.

## For developers

```
python -m venv .venv && .venv\Scripts\pip install -e ".[dev]"
.venv\Scripts\python -m pytest tests           # the brain
cd clients && cargo test --locked -p kaarya-client-core -p kaarya-windows   # the client
```

`src/kaarya` is the brain (planner loop, instant commands, app guides in
`windows_apps.py`, safety gate, Live mode). `clients/` is the Rust client
(`clients/README.md`). `protocol/` is the brain-client message format.

## Credits and licence

Kaarya is built on [Freefall](https://github.com/walidboulanouar/freefall), an
open-source computer-use agent by the Freefall contributors, under the MIT
licence. Kaarya adds the Windows Live mode (Gemini listens, Claude acts),
instant commands, click by name on Windows, the app guides, Windows Excel and
Office handling, the safety watchdog and freeze fixes, and the Windows
installer.

MIT licence: see [LICENSE](LICENSE). Kaarya is not affiliated with Anthropic,
Google, Microsoft or the makers of the apps it works with.
