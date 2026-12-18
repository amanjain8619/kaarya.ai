"""Click by name: full-screen drive mode on Windows, when turned on.

The planner used to find every button by looking at a screenshot and
writing pixel coordinates, and a near miss cost a whole turn. With
`front_elements` on, the brain asks the client once per turn for the controls
of the window in front (`ax.query`), shows them to the planner by name, and
sends `press #N` as a click on that control's centre. The client runs no
element lines in this mode and is asked nothing unless the switch is on.
"""

import asyncio
import json

from kaarya.commands import NORM1000, Command, LineParser, Rejected
from kaarya.elements import parse_table
from test_background_recovery import planner
from test_server import ack, client, send

ELEMENTS = [
    {"n": 1, "role": "button", "title": "Search", "x": 80, "y": 10, "w": 20, "h": 10},
    {"n": 2, "role": "field", "title": "Query", "x": 10, "y": 40, "w": 60, "h": 12},
    {"n": 3, "role": "button", "title": "Later", "x": 10, "y": 70, "w": 20, "h": 10, "enabled": False},
]


def table():
    return parse_table({"table": "front1", "frame_seq": 1, "frame": [128, 96], "elements": ELEMENTS})


def parsed(text, **kw):
    p = LineParser(width=128, height=96, elements=table(), **kw)
    return p.feed(text) + p.flush()


def test_element_lines_go_out_as_clicks_on_the_elements_centre():
    out = parsed('press #1\ntype #2 "hello world"\nfocus #2\nclick 5 5\n', clicks=True)
    assert all(isinstance(c, Command) for c in out)
    assert [c.raw for c in out] == ["click 90 15", "click 40 46", 'type "hello world"', "click 40 46", "click 5 5"]
    assert [c.index for c in out] == [0, 1, 2, 3, 4], "every line that goes out has its own number"
    assert out[0].args["x"], out[0].args["y"] == (90, 15)
    # On the 0-1000 grid the model's own numbers are converted; an element's place is pixels already.
    grid = parsed("press #1\nclick 500 500\n", clicks=True, space=NORM1000)
    assert [(c.args["x"], c.args["y"]) for c in grid] == [(90, 15), (64, 48)]


def test_an_element_that_is_missing_or_disabled_is_refused_with_the_usual_words():
    out = parsed("press #9\npress #3\npress #1 twice\n", clicks=True)
    assert all(isinstance(r, Rejected) for r in out)
    assert [r.reason for r in out][:2] == ["no element #9 in the table", "element #3 is disabled"]
    # Without the switch nothing changes: an element line stays an element line.
    assert [c.verb for c in parsed('press #1\ntype #2 "x"\n')] == ["el_press", "el_type"]


async def run_task(ws, s, text, reply_to_query=True, elements=ELEMENTS):
    await send(ws, "client.state", held=[], frontmost_app=None, pointer={"x": 1, "y": 1}, drive_consent=True)
    await send(ws, "input.text.append", text=text)
    lines, queries = [], 0
    async with asyncio.timeout(15):
        while True:
            event = json.loads(await ws.recv())
            data = event["data"]
            if event["type"] == "ax.query":
                queries += 1
                if reply_to_query:
                    await send(ws, "ax.result", query_id=data["query_id"], app=None, elements=elements, frame=[128, 96])
            elif event["type"] == "computer.commands":
                for c in data["cmds"]:
                    assert "element" not in c, "the client gets no element line"
                    if not c["line"].startswith("done"):
                        lines.append(c["line"])
                    await ack(ws, c)
            elif event["type"] == "confirm.request":
                await send(ws, "confirm.reply", confirm_id=data["confirm_id"], approved=True)
            elif event["type"] == "task.updated" and data.get("state") in ("done", "stopped", "failed"):
                return lines, queries, data["state"]


def test_the_planner_sees_the_front_windows_controls_and_presses_one_by_name(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [["press #1"], ['done "searched"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.query"]) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            s.cfg.front_elements = True
            return await run_task(ws, s, "Find the control that starts a search and use it.")

    lines, queries, state = asyncio.run(run())
    assert (lines, state) == (["click 90 15"], "done")
    assert queries == 2, "one question per planner turn"
    system, context = seen[0]
    assert "press #N" in system and "box #N" not in system
    assert '#1 button "Search" @90,15' in context and '#2 field "Query" @40,46' in context
    assert '#3 button "Later" (disabled)' in context
    assert "Elements: a turn that has an element list" in system


def test_nothing_is_asked_unless_it_is_turned_on(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    for kw in (
        dict(on=False, mode="drive", platform="windows"),
        dict(on=True, mode="drive", platform="macos"),
        dict(on=True, mode="dry-run", platform="windows"),
    ):
        seen = []
        planner(monkeypatch, [["click 5 5"], ['done "ok"']], seen)

        async def run(kw=kw):
            async with client(kw["mode"], platform=kw["platform"], drive_consent=True, capabilities=["ax.query"]) as (
                ws,
                s,
            ):
                s.cfg.provider = "openrouter:test/planner"
                s.cfg.front_elements = kw["on"]
                return await run_task(ws, s, "Find the control that starts a search and use it.")

        lines, queries, _state = asyncio.run(run())
        assert queries == 0, kw
        assert "#1 button" not in seen[0][1] and "press #N" not in seen[0][0], kw


def test_a_client_that_does_not_answer_costs_little_and_is_left_alone_for_a_while(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    monkeypatch.setattr("kaarya.server.session.FRONT_ELEMENTS_TIMEOUT_S", 0.15)
    seen = []
    planner(monkeypatch, [["click 5 5"], ["click 6 6"], ["click 7 7"], ['done "ok"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.query"]) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            s.cfg.front_elements = True
            return await run_task(ws, s, "Click three things on this page.", reply_to_query=False)

    lines, queries, state = asyncio.run(run())
    assert state == "done" and len(lines) == 3
    # Seen on a real PC: a page that did not answer was asked again on the next turn, and again.
    assert queries == 1, "after one read with no answer the questions stop for a minute"
    assert all("#1 button" not in context for _system, context in seen)


def test_an_empty_or_misfit_list_is_not_shown(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [["press #1"], ['done "ok"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.query"]) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            s.cfg.front_elements = True
            return await run_task(ws, s, "Find the control that starts a search and use it.", elements=[])

    lines, _queries, _state = asyncio.run(run())
    assert lines == [], "no list this turn: the element line is refused, nothing is clicked"
    assert "press #N" not in seen[0][0].split("Mode: drive on Windows")[0], "the grammar does not offer it"
    assert "A turn without a list: use coordinates" in seen[0][0]
    assert "no element table this turn; use coordinates" in seen[1][1]
