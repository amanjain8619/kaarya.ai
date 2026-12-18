"""Windows drive mode: what people say most runs without a model call.

Measured on a real PC: one planner step takes 2 to 3 seconds, nearly all of
it waiting for the model's first word, and "pause the video" took a hosted
planner between 2 and 24 steps. These phrases map straight to a key or a
window placement and run in a fraction of a second.
"""

import asyncio
import json

import pytest

from kaarya import instant
from test_background_recovery import planner
from test_server import ack, client, send

YOUTUBE = "(530) What exactly is Zepto up to? - YouTube - Brave (brave)"


def lines(text, front=None, focus_role=None, **kw):
    kw = {"platform": "windows", "drive": True, **kw}
    hit = instant.match(text, front=front, focus_role=focus_role, **kw)
    return None if hit is None else instant.plan(hit, 1280, 720, (10, 10))


@pytest.mark.parametrize(
    "said, expected",
    [
        ("Pause the video.", ["press k"]),
        ("resume", ["press k"]),
        ("play", ["press k"]),
        ("Open in full screen.", ["press f"]),
        ("full screen", ["press f"]),
        ("next video", ["press shift+n"]),
    ],
)
def test_youtube_in_front_uses_its_own_keys(said, expected):
    assert lines(said, front=YOUTUBE) == expected
    # While a text box has the keyboard a letter would be typed into it: the model looks first.
    assert lines(said, front=YOUTUBE, focus_role="field") is None


@pytest.mark.parametrize(
    "said, expected",
    [
        # Seen on a real PC: "full screen" pressed F11, which hid the browser's
        # tabs and address bar; the user meant as big as it goes, and said
        # "maximize" after it, twice.
        ("full screen", ['open "snap maximize"']),
        ("make it full screen", ['open "snap maximize"']),
        ("clear the drawings", ["clear"]),
        ("mute", ["press mute"]),
        ("Unmute the sound", ["press mute"]),
        ("volume up", ["press volumeup"] * 5),
        ("Turn the volume down.", ["press volumedown"] * 5),
        ("make it louder", ["press volumeup"] * 5),
        ("go back", ["press alt+left"]),
        ("forward", ["press alt+right"]),
        ("refresh the page", ["press f5"]),
        ("new tab", ["press ctrl+t"]),
        ("Open a new tab", ["press ctrl+t"]),
        ("close this tab", ["press ctrl+w"]),
        ("reopen the closed tab", ["press ctrl+shift+t"]),
        ("close this window", ["press alt+f4"]),
        ("minimize", ['open "snap minimize"']),
        ("Maximize this window", ['open "snap maximize"']),
        ("snap this window to the left", ['open "snap left"']),
        ("move it to the top right corner", ['open "snap top right"']),
        ("put this on the bottom left", ['open "snap bottom left"']),
        ("show desktop", ["press win+d"]),
        ("switch window", ["press alt+tab"]),
        ("copy", ["press ctrl+c"]),
        ("paste it", ["press ctrl+v"]),
        ("undo", ["press ctrl+z"]),
        ("select all", ["press ctrl+a"]),
        ("save the file", ["press ctrl+s"]),
        ("take a screenshot", ["press win+shift+s"]),
        # What was already instant still is, and settings pages ride on open.
        ("scroll down", ["scroll 10 10 0 360"]),
        ("open Bluetooth settings", ['open "Bluetooth settings"']),
        ("open Notepad", ['open "Notepad"']),
    ],
)
def test_common_requests_run_without_a_model(said, expected):
    assert lines(said, front="Untitled - Notepad (Notepad)") == expected


def test_pause_presses_space_only_in_a_player():
    """Found by review: "pause the music" pressed Space with Notepad or Word in
    front, which types a space (and asks when the focus is unknown)."""
    assert lines("pause the music", front="Spotify Premium (Spotify)") == ["press space"]
    assert lines("pause the music", front="Lofi - YouTube - Brave (brave)") == ["press k"]
    for front in ("Untitled - Notepad (Notepad)", "YouTube script.docx - Word (WINWORD)"):
        assert lines("pause the music", front=front) is None, front


def test_close_this_window_never_on_the_desktop():
    """Alt+F4 with the desktop in front opens Shut Down Windows."""
    assert lines("close this window", front="Program Manager (explorer)") is None
    assert lines("close this window", front="Untitled - Notepad (Notepad)") == ["press alt+f4"]


@pytest.mark.parametrize(
    "said",
    [
        "play the first video",
        "pause the video and open Notepad",
        "open YouTube in Brave, search for Ashish Chanchlani and play the first video",
        "save the file as report.txt",
        "copy this file to the desktop",
        "forward the email to Ram",
        "close the door",
        "up",
        "down",
        "stop",
        "next video",  # not on YouTube: the model decides what "next" means
        "put Notepad on the left and Brave on the right",
        "open four floating windows side by side",
    ],
)
def test_anything_that_needs_judgment_goes_to_the_model(said):
    assert lines(said, front="Untitled - Notepad (Notepad)") is None


def test_only_windows_drive_mode_and_never_kaaryas_own_window():
    assert lines("pause the video", front=YOUTUBE, drive=False) is None
    assert lines("pause the video", front=YOUTUBE, platform="macos") is None
    assert lines("close this window", front="Kaarya - LIVE mode with Sonnet (cmd)") is None
    # Every line is one the command grammar accepts.
    from kaarya.commands import parse_line

    for _pattern, out in instant.WINDOWS:
        for line in out if isinstance(out, list) else []:
            assert parse_line(line).verb in ("press", "open", "clear"), line


def test_pause_runs_in_one_step_with_no_planner_call(monkeypatch):
    # Seen on a real PC: "Pause the video." took a hosted planner 24 turns and 75 seconds, and failed.
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [['done "the model was asked"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            state = {"held": [], "frontmost_app": None, "pointer": {"x": 1, "y": 1}, "drive_consent": True}
            await send(ws, "client.state", **state, front_window=YOUTUBE)
            await send(ws, "input.text.append", text="Pause the video.")
            got = []
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    data = event["data"]
                    if event["type"] == "computer.commands":
                        for c in data["cmds"]:
                            got.append(c["line"])
                            await ack(ws, c)
                    elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                        return got, data["state"]

    got, state = asyncio.run(run())
    assert (got, state) == (["press k"], "done")
    assert seen == [], "no model was called"


def test_every_phrase_the_live_model_is_told_about_is_instant():
    # The live model rewords what it hears; it is told the exact words that
    # skip the planner. Each of them must really do so.
    import re

    from kaarya.live.agent import DELEGATE_PROMPT

    told = DELEGATE_PROMPT.split("exactly one of these:")[1].split("When the user asks for just one")[0]
    phrases = [
        p
        for p in re.findall(r'"([^"]+)"', told)
        if p not in ("open NAME", "set volume to N") and not p.startswith("click ")
    ]
    assert len(phrases) >= 40
    for said in phrases + ["snap this window to the top right", "snap this window to the bottom left"]:
        assert lines(said, front=YOUTUBE) is not None, said


@pytest.mark.parametrize(
    "said, expected",
    [
        # Seen on a real PC: "set volume to 50%" was 7 planner steps and 16 s on a slider.
        ("Set volume to 50%.", ['open "volume 50"']),
        ("volume 30", ['open "volume 30"']),
        ("turn the volume up to 80 percent", ['open "volume 80"']),
        ("set the sound level to 0", ['open "volume 0"']),
        ("max volume", ['open "volume 100"']),
        ("open downloads", ['open "downloads"']),
        ("Open the Documents folder.", ['open "Documents"']),
        ("close all tabs", ["press ctrl+shift+w"]),
        ("scroll to the top", ["press ctrl+home"]),
        ("go to the bottom of the page", ["press ctrl+end"]),
        ("reset zoom", ["press ctrl+0"]),
        ("find on page", ["press ctrl+f"]),
        ("print this page", ["press ctrl+p"]),
        ("task manager", ['open "Task Manager"']),
        ("show notifications", ["press win+n"]),
    ],
)
def test_levels_folders_and_page_keys_run_without_a_model(said, expected):
    assert lines(said, front=YOUTUBE) == expected


def test_a_level_out_of_range_or_a_shortcut_that_means_something_else_goes_to_the_model():
    assert lines("set volume to 150", front=YOUTUBE) is None
    assert lines("set volume to 50 and open Notepad", front=YOUTUBE) is None
    # ctrl+shift+w closes all tabs only in a browser.
    assert lines("close all tabs", front="Untitled - Notepad (Notepad)") is None
    assert lines("close all tabs", front=None) is None
    assert lines("find", front=YOUTUBE) is None


def test_a_volume_the_client_could_not_set_is_a_recoverable_error():
    from kaarya.server import dispatch

    assert "volume_failed" in dispatch.DRIVE_RECOVERABLE
    assert "volumeup" in dispatch.DRIVE_HINTS["volume_failed"]


def test_the_planner_is_told_to_batch_what_it_is_sure_of():
    from kaarya.brain import prompt

    assert "into one reply" in prompt.WINDOWS_DRIVE_HINT
    assert 'open "volume 40"' in prompt.WINDOWS_PLAYBOOK
    assert '"Downloads"' in prompt.WINDOWS_PLAYBOOK


WINDOWS = [
    "(537) MOON: Night Drive Mix | Synthwave Radio - YouTube - Brave (brave)",
    "Settings (SystemSettings)",
    "*notes - Notepad (Notepad)",
    "Paris weather - Search - Personal - Microsoft\u200b Edge (msedge)",
    "Contoso: Your order has shipped - Gmail - Brave (brave) [minimized]",
]


@pytest.mark.parametrize(
    "said, expected",
    [
        # Seen on a real PC: "maximize Brave" was sent as "maximize" and
        # maximized Settings, which was in front.
        ("Maximize Brave.", ['open "window brave"', 'open "snap maximize"']),
        ("maximize the Brave window", ['open "window brave"', 'open "snap maximize"']),
        ("minimize Notepad", ['open "window notepad"', 'open "snap minimize"']),
        ("switch to Brave", ['open "window brave"']),
        ("go to Settings", ['open "window settings"']),
        ("bring up Notepad", ['open "window notepad"']),
        ("switch to Edge", ['open "window edge"']),
        ("switch to contoso", ['open "window contoso"']),
        ("close Notepad", ['open "window notepad"', "press alt+f4"]),
        ("snap Notepad to the left", ['open "window notepad"', 'open "snap left"']),
        ("move Edge to the bottom right corner", ['open "window edge"', 'open "snap bottom right"']),
    ],
)
def test_a_window_the_user_names_is_brought_forward_first(said, expected):
    assert lines(said, front="Settings (SystemSettings)", windows=WINDOWS) == expected


@pytest.mark.parametrize(
    "said",
    [
        "close the mail",  # a page that mentions mail is not an app to close
        "close contoso",  # nor is a tab: alt+f4 would close the whole browser
        "close the door",
        "switch to Excel",  # not open: the model opens it
        "go to youtube.com",
        "close Kaarya",
        "put Notepad on the left and Brave on the right",
        "minimize everything",
        "switch to the other one",
    ],
)
def test_a_name_that_is_no_open_app_goes_to_the_model(said):
    assert lines(said, front="Settings (SystemSettings)", windows=WINDOWS) is None
    # Without the list of open windows nothing is guessed.
    assert lines("maximize Brave", front="Settings (SystemSettings)") is None


def test_full_screen_means_the_player_for_a_video_and_as_big_as_it_goes_otherwise():
    assert lines("full screen", front=YOUTUBE) == ["press f"]
    assert lines("exit full screen", front=YOUTUBE) == ["press escape"]
    assert lines("exit full screen", front=YOUTUBE + " [full screen]") == ["press f"]
    covering = "Docs - Brave (brave) [full screen]"
    assert lines("full screen", front=covering) == ["press f11"], "a second time leaves it, as before"
    assert lines("exit full screen", front=covering) == ["press f11"]
    assert lines("exit full screen", front="Untitled - Notepad (Notepad)") is None


def test_an_instant_open_that_finds_nothing_goes_to_the_planner(monkeypatch):
    # Seen on a real PC: "open YouTube" and "Open the Contoso mail" stopped
    # with "no app or folder by that name" and had to be asked again.
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [["press ctrl+t"], ['done "Contoso is open"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            state = {"held": [], "frontmost_app": None, "pointer": {"x": 1, "y": 1}, "drive_consent": True}
            await send(ws, "client.state", **state, front_window="New Tab - Brave (brave)", open_windows=WINDOWS)
            await send(ws, "input.text.append", text="open Contoso")
            got, errors = [], []
            async with asyncio.timeout(15):
                while True:
                    event = json.loads(await ws.recv())
                    data = event["data"]
                    if event["type"] == "computer.commands":
                        for c in data["cmds"]:
                            got.append(c["line"])
                            if c["line"].startswith("open "):
                                result = dict(cmd_id=c["cmd_id"], at=1, ok=False, error="open_not_found")
                                await send(ws, "computer.command.results", results=[result])
                            else:
                                await ack(ws, c)
                    elif event["type"] == "error":
                        errors.append(data)
                    elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                        return got, errors, data["state"]

    got, errors, state = asyncio.run(run())
    assert got[:2] == ['open "Contoso"', "press ctrl+t"] and state == "done", (got, state)
    assert errors == [], "the user is not told it failed: the planner took over"
    system, context = seen[0]
    assert "nothing is named 'Contoso'" in context
    # The planner knows what is open, and how to bring one of those windows forward.
    assert '"open_windows": ["(537) MOON: Night Drive Mix' in context
    assert 'open "window WORDS"' in system and "DRAWING:" in system


def test_the_live_model_hands_drawing_to_the_planner_and_keeps_names():
    from kaarya.live.agent import DELEGATE_PROMPT, DELEGATE_TOOL_NAMES

    assert DELEGATE_TOOL_NAMES == {"task", "say"}, "it has no draw tool of its own in this mode"
    assert "draw a tic tac toe grid" in DELEGATE_PROMPT
    assert 'Never shorten "maximize Brave" to "maximize"' in DELEGATE_PROMPT
    assert "draw(lines)" not in DELEGATE_PROMPT
