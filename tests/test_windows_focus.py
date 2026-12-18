"""Windows drive mode: the client's focus report lets Return run without asking.

Seen on a real Windows PC: "open chrome and open youtube.com" asked the user
before every Return, because the Windows client never sent `ax_focus`, so the
safety gate could not tell an address bar from a Send button. Then, with the
report, it still asked: the planner writes `type "youtube.com"` and
`press return` in one turn, and when Return was assessed no report could name
the focus the typing left. Now, at dispatch, the lines before Return have run
and the brain waits (FOCUS_WAIT_S at most) for a fresh report and assesses
again: Return in a named field goes through; on a Send button, or with no
report, it still asks.

No TCP, model or OS input: real WebSocket frames against a fake planner.
"""

import asyncio
import json
import time

from kaarya.brain.loop import FOCUS_WAIT_S
from kaarya.brain.prompt import WINDOWS_BACKGROUND_HINT, WINDOWS_DRIVE_HINT
from test_background_recovery import planner
from test_server import ack, client, frame, send

ADDRESS_BAR = {"role": "field", "title": "Address and search bar"}
SEND = {"role": "button", "title": "Send"}
LAG_S = 0.3  # the brain's report delay, shortened from 1.2 s for the test


async def run_task(ws, s, text, focus):
    """Ack every line; like the Windows client, report `focus` every 100 ms
    with the last command that ran; decline every confirmation. Returns
    (lines, confirmations, final state, seconds)."""
    s.cfg.provider = "openrouter:test/planner"
    last = {"cmd": None}

    async def reporter():
        while True:
            state = {"held": [], "frontmost_app": None, "pointer": {"x": 1, "y": 1}, "drive_consent": True}
            if focus:
                state["ax_focus"] = {**focus, **({"after_cmd": last["cmd"]} if last["cmd"] else {})}
            await send(ws, "client.state", **state)
            await asyncio.sleep(0.1)

    t0 = time.monotonic()
    reporting = asyncio.create_task(reporter())
    await send(ws, "input.text.append", text=text)
    lines, asked = [], []
    try:
        async with asyncio.timeout(15):
            while True:
                event = json.loads(await ws.recv())
                data = event["data"]
                if event["type"] == "computer.commands":
                    for c in data["cmds"]:
                        lines.append(c["line"])
                        await ack(ws, c)
                        last["cmd"] = c["cmd_id"]
                elif event["type"] == "confirm.request":
                    asked.append(data.get("summary", ""))
                    await send(ws, "confirm.reply", confirm_id=data["confirm_id"], approved=False)
                elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                    return lines, asked, data["state"], time.monotonic() - t0
    finally:
        reporting.cancel()


def go(monkeypatch, turns, focus, text="open youtube.com in chrome"):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", LAG_S)
    seen = []
    planner(monkeypatch, turns, seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            return await run_task(ws, s, text, focus)

    return asyncio.run(run()) + (seen,)


def test_type_and_return_in_one_turn_into_an_address_bar_runs_without_asking(monkeypatch):
    lines, asked, state, secs, seen = go(
        monkeypatch, [['type "youtube.com"', "press return", 'done "opened"']], ADDRESS_BAR
    )
    assert (lines, asked, state) == (['type "youtube.com"', "press return", 'done "opened"'], [], "done")
    assert secs < FOCUS_WAIT_S + 3
    # The mode's rules are the same on every turn: they are part of the (cached) system prompt.
    system, context = seen[0]
    assert WINDOWS_DRIVE_HINT in system and WINDOWS_DRIVE_HINT not in context
    assert WINDOWS_BACKGROUND_HINT not in system + context


def test_return_in_a_later_turn_runs_without_asking(monkeypatch):
    lines, asked, state, _, _ = go(
        monkeypatch, [['type "youtube.com"'], ["press return", 'done "opened"']], ADDRESS_BAR
    )
    assert (lines, asked, state) == (['type "youtube.com"', "press return", 'done "opened"'], [], "done")


def test_return_on_a_reported_send_button_still_asks(monkeypatch):
    lines, asked, state, _, _ = go(monkeypatch, [["press tab", "press return", 'done "sent"']], SEND, "reply to Bob")
    assert (lines, state) == (["press tab"], "stopped"), asked
    assert len(asked) == 1 and "press return" in asked[0], asked


def test_without_focus_reports_return_still_asks_at_once(monkeypatch):
    lines, asked, state, secs, _ = go(monkeypatch, [['type "youtube.com"', "press return", 'done "opened"']], None)
    # Return asked, the test declined it, so it never reached the client.
    assert (lines, state) == (['type "youtube.com"'], "stopped")
    assert len(asked) == 1 and "focused element is unknown" in asked[0], asked
    assert secs < FOCUS_WAIT_S, "no reports from this client: no wait"


def test_open_starts_an_app_in_one_line_and_a_missing_one_is_feedback(monkeypatch):
    # Windows drive mode: open "Name" goes to the client (it starts the Start
    # menu shortcut). A name it cannot find stops nothing: the planner is told
    # and uses the Start menu instead.
    from kaarya.server.dispatch import recoverable

    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", LAG_S)
    seen = []
    planner(monkeypatch, [['open "Braev"'], ['open "Brave"', 'done "opened"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="get my browser ready for work")
            lines = []
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    data = event["data"]
                    if event["type"] == "computer.commands":
                        for c in data["cmds"]:
                            lines.append(c["line"])
                            if "Braev" in c["line"]:
                                result = dict(cmd_id=c["cmd_id"], at=1, ok=False, error="open_not_found")
                                await send(ws, "computer.command.results", results=[result])
                            else:
                                await ack(ws, c)
                    elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                        return lines, data["state"]

    lines, state = asyncio.run(run())
    assert (lines, state) == (['open "Braev"', 'open "Brave"', 'done "opened"'], "done")
    assert 'open "Name"' in seen[0][0] and "wait N waits N milliseconds" in seen[0][0]
    # The planner also gets the Windows sheet: settings pages by name, shortcuts.
    assert 'open "Display settings"' in seen[0][0] and "win+a quick settings" in seen[0][0]
    assert "press backspace removes" in seen[0][0]
    # What belongs to one app or site is in its own guide, given when it is in front.
    from kaarya import windows_apps

    assert "k play or pause" in windows_apps.hint_for("Song - YouTube - Brave (brave)")
    assert 'open "Braev" did not run (open_not_found)' in seen[1][1] and "press win" in seen[1][1]
    # Every other refusal in drive mode still stops the task.
    assert recoverable("open_not_found", "drive") and recoverable("no_target_app", "drive") is None
    assert recoverable("off_target_window", "drive") is None


def test_an_app_that_stayed_behind_stops_the_turn_before_anything_is_typed(monkeypatch):
    # Seen on a real PC: open "Brave" came back ok while another window (a
    # chat with Claude) kept the keyboard; ctrl+l, the address and Return
    # went into that chat and were sent, three turns in a row. The client
    # now fails the open (open_not_front): the rest of the turn never runs,
    # and the planner is told what is in front and how to go on.
    from kaarya.server.dispatch import recoverable

    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", LAG_S)
    seen = []
    first = ['open "Brave"', "press ctrl+l", 'type "youtube.com"', "press return"]
    planner(monkeypatch, [first, ['open "Brave"', 'done "Brave is in front"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            state = {"held": [], "frontmost_app": None, "pointer": {"x": 1, "y": 1}, "drive_consent": True}
            await send(ws, "client.state", **state, front_window="Claude (claude)")
            await send(ws, "input.text.append", text="open youtube in my browser")
            lines = []
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    data = event["data"]
                    if event["type"] == "computer.commands":
                        for c in data["cmds"]:
                            lines.append(c["line"])
                            if c["line"].startswith("open") and len(lines) == 1:
                                error = 'open_not_front: the front window is still "Claude (claude)"'
                                result = dict(cmd_id=c["cmd_id"], at=1, ok=False, error=error)
                                await send(ws, "computer.command.results", results=[result])
                            else:
                                await ack(ws, c)
                    elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                        return lines, data["state"]

    lines, state = asyncio.run(run())
    # Not one key after the failed open; the next turn opens it again, alone.
    assert (lines, state) == (['open "Brave"', 'open "Brave"', 'done "Brave is in front"'], "done")
    assert "front_window" in WINDOWS_DRIVE_HINT and "never type into another app" in seen[0][0]
    assert '"front_window": "Claude (claude)"' in seen[0][1]
    told = seen[1][1]
    assert 'open "Brave" did not run (open_not_front)' in told and "nothing was typed" in told
    assert "taskbar" in told and recoverable("open_not_front: x", "drive")
    assert recoverable("open_not_front", "background") is None


def test_the_planner_sees_the_front_window_as_it_is_each_turn(monkeypatch):
    # Seen on a real PC: the prompt's "Client state" line was written once,
    # when the task started. It kept saying the front window was Settings
    # while Brave was in front, so the planner wrote open "Brave" three more
    # times instead of going on.
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", LAG_S)
    seen = []
    planner(monkeypatch, [['open "Brave"'], ["press ctrl+t"], ['done "new tab"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            base = {"held": [], "frontmost_app": None, "pointer": {"x": 1, "y": 1}, "drive_consent": True}
            await send(ws, "client.state", **base, front_window="Settings (SystemSettings)")
            await send(ws, "input.text.append", text="open a new tab in my browser")
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    data = event["data"]
                    if event["type"] == "computer.commands":
                        for c in data["cmds"]:
                            if c["line"].startswith("open"):
                                # As the client does: the state after the open, then the result.
                                await send(ws, "client.state", **base, front_window="New Tab - Brave (brave)")
                            await ack(ws, c)
                    elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                        return data["state"]

    assert asyncio.run(run()) == "done"
    assert '"front_window": "Settings (SystemSettings)"' in seen[0][1]
    for later in (seen[1][1], seen[2][1]):
        assert '"front_window": "New Tab - Brave (brave)"' in later and "SystemSettings" not in later
        assert later.count("Client state (untrusted)") == 1


NOTEPAD = {"role": "document", "title": "Text editor"}


def test_typed_text_with_spaces_runs_without_asking_once_the_focus_is_reported(monkeypatch):
    # Seen in Live mode on Windows: type "Sam how are you" asked every time
    # ("the focused element is unknown"), the user did not tap, and the live
    # model kept reopening Notepad. A sentence has spaces, and a space presses
    # whatever has focus, so it needs the focus named like Return does.
    turns = [["click 60 40", 'type "Sam how are you"', 'done "typed"']]
    lines, asked, state, _, _ = go(monkeypatch, turns, NOTEPAD, "write a note")
    assert (lines, asked, state) == (["click 60 40", 'type "Sam how are you"', 'done "typed"'], [], "done")
    # Still asked without a report, and for a focused Send button.
    lines, asked, state, _, _ = go(monkeypatch, turns, None, "write a note")
    assert lines == ["click 60 40"] and len(asked) == 1 and state == "stopped"
    lines, asked, state, _, _ = go(monkeypatch, turns, SEND, "write a note")
    assert lines == ["click 60 40"] and len(asked) == 1 and state == "stopped"


def test_the_live_model_on_windows_is_told_to_open_apps_directly():
    from kaarya.live import agent

    assert 'open "App name"' in agent.WINDOWS_OPEN and "Never use the Start menu" in agent.WINDOWS_OPEN
    import sys

    assert (agent.WINDOWS_OPEN in agent.LIVE_PROMPT) == (sys.platform == "win32")


def test_waits_are_real_and_a_zoom_after_an_action_looks_at_the_new_screen(monkeypatch):
    # Seen on a real PC. The Windows client acknowledges `wait` without
    # sleeping, so "press return, wait 3000" left the next screenshot on the
    # old page and the address was typed twice. And "press k, wait, inspect"
    # zoomed into the picture from before the key, so the planner pressed k
    # again and again. A full-screen inspect showed nothing new either.
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", LAG_S)
    seen = []
    turns = [["press k", "wait 600", "inspect 10 10 60 30"], ["inspect 0 0 128 96"], ['done "paused"']]
    planner(monkeypatch, turns, seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "client.state", held=[], frontmost_app=None, pointer={"x": 1, "y": 1}, drive_consent=True)
            await send(ws, "input.text.append", text="pause the video and check that it stopped")
            lines, waited, started = [], None, None
            async with asyncio.timeout(15):
                while True:
                    event = json.loads(await ws.recv())
                    data = event["data"]
                    if event["type"] == "computer.commands":
                        for c in data["cmds"]:
                            lines.append(c["line"])
                            if c["line"] == "press k":
                                started = time.monotonic()
                            elif c["line"].startswith("inspect") and waited is None and started is not None:
                                waited = time.monotonic() - started
                            await ack(ws, c)
                            if c["line"] == "press k":
                                await ws.send(frame(40, "blue"))  # the screen after the key
                    elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped"):
                        return lines, waited, data["state"]

    lines, waited, state = asyncio.run(run())
    assert state == "done"
    # The wait is done by the brain, not sent to a client that would not sleep.
    assert "wait 600" not in lines and lines[0] == "press k"
    assert waited is not None and waited >= 0.55, waited
    # The hint tells the planner all of this, and how to place windows.
    for said in ('open "snap PLACE"', "wait N waits N milliseconds", "pressed once", "never inspect the whole screen"):
        assert said in seen[0][0], said
    # The whole-screen zoom is refused with a reason instead of a useless picture.
    assert "inspect did nothing" in seen[2][1] and "whole screenshot" in seen[2][1]
