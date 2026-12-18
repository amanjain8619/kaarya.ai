"""What a night of real use on a Windows PC showed, and three ideas taken
from other open desktop agents (Opensky, DeskDive).

- Drawings: the overlay is never in the screenshots, so the planner could not
  see the grid it had drawn, drew it again and hit the client's limit; the
  same reply still said "done". Big writing was drawn letter by letter.
- Thinking: Claude Sonnet 5.5 thinks at high effort unless told otherwise and
  thinking counts toward max_tokens; with 600 some replies were all thinking.
- "Keep scrolling" arrived as fourteen separate "scroll down" requests.
- Click a control by its name without a model call (Opensky looks a named
  control up locally first).
- Finish from the window's title instead of another screenshot turn (DeskDive
  verifies a step from OS state).
- A well-known site opens in a new tab at once.
"""

import asyncio
import json

import pytest

from kaarya import draw, instant
from kaarya.commands import Command, Rejected, parse_line
from kaarya.providers import anthropic
from kaarya.providers.base import Message, ProviderError
from test_background_recovery import planner
from test_server import ack, client, send

STATE = {"held": [], "frontmost_app": None, "pointer": {"x": 1, "y": 1}, "drive_consent": True}
ELEMENTS = [
    {"n": 1, "role": "button", "title": "Search", "x": 80, "y": 10, "w": 20, "h": 10},
    {"n": 2, "role": "row", "title": "Apps", "x": 10, "y": 40, "w": 60, "h": 12},
    {"n": 3, "role": "text", "title": "Apps", "x": 14, "y": 41, "w": 20, "h": 10},
    {"n": 4, "role": "button", "title": "Show more", "x": 10, "y": 60, "w": 20, "h": 8},
    {"n": 5, "role": "button", "title": "Show more", "x": 90, "y": 80, "w": 20, "h": 8},
]


async def run(ws, text, replies=None, elements=ELEMENTS, front="Settings (SystemSettings)", windows=None):
    """Send `text`; answer the brain as a client would. replies: line prefix -> error."""
    await send(ws, "client.state", **STATE, front_window=front, **({"open_windows": windows} if windows else {}))
    await send(ws, "input.text.append", text=text)
    lines, errors, queries = [], [], 0
    async with asyncio.timeout(20):
        while True:
            event = json.loads(await ws.recv())
            data = event["data"]
            if event["type"] == "ax.query":
                queries += 1
                await send(ws, "ax.result", query_id=data["query_id"], app=None, elements=elements, frame=[128, 96])
            elif event["type"] == "computer.commands":
                for c in data["cmds"]:
                    lines.append(c["line"])
                    error = next((e for p, e in (replies or {}).items() if c["line"].startswith(p)), None)
                    if error:
                        await send(
                            ws,
                            "computer.command.results",
                            results=[dict(cmd_id=c["cmd_id"], at=1, ok=False, error=error)],
                        )
                    else:
                        await ack(ws, c)
            elif event["type"] == "confirm.request":
                await send(ws, "confirm.reply", confirm_id=data["confirm_id"], approved=True)
            elif event["type"] == "error":
                errors.append(data["message"])
            elif (
                event["type"] == "task.updated"
                and data.get("state") in ("done", "stopped", "failed")
                and data.get("title") == text  # not a late word about the task before
            ):
                return lines, errors, queries, data["state"]


def session(names=False):
    caps = ["ax.query", "draw"] if names else ["draw"]
    return client("drive", platform="windows", drive_consent=True, capabilities=caps)


# ------------------------------------------------------------------ drawing
def test_big_writing_is_one_label_with_a_size():
    p = parse_line('label 300 300 "PAPER" size=120 keep', width=1280, height=720)
    assert isinstance(p, Command) and p.args["size"] == 120 and p.raw == 'label 300 300 "PAPER" size=120 keep'
    assert isinstance(parse_line('label 1 1 "x" size=900', width=1280, height=720), Rejected)
    assert isinstance(parse_line("circle 5 5 5 size=40", width=1280, height=720), Rejected), "text only"
    assert draw.DrawBudget().max_kept == 40


def test_the_planner_is_told_what_it_drew_and_done_waits_for_the_drawing(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    grid = ["line 50 20 50 80 keep", "line 80 20 80 80 keep", 'done "Drew the grid."']
    planner(
        monkeypatch,
        [grid, ["circle 64 48 8 keep", 'done "Drew an O."'], ["clear", "circle 64 48 8 keep"], ['done "Drew an O."']],
        seen,
    )

    async def go():
        async with session() as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            first = await run(ws, "draw a tic tac toe grid in the middle of the screen")
            kept = list(s.kept_drawings)
            # The next task: the client is full and refuses the new mark once.
            refused = {"circle": "draw_limit"} if True else None
            second = await run(ws, "draw an O in the center square of the grid", replies=refused)
            return first, kept, second, list(s.kept_drawings)

    first, kept, second, after = asyncio.run(go())
    # Each kept drawing got an id, so one of them can be erased later.
    assert first[3] == "done" and kept == ["line 50 20 50 80 @d1 keep", "line 80 20 80 80 @d2 keep"]
    assert first[0][:2] == kept, "the client gets the line with its id"
    # A later task is told what is on the screen, with its coordinates.
    context = seen[1][1]
    assert (
        "Your drawings that are on the screen now" in context
        and "line 50 20 50 80 @d1 keep; line 80 20 80 80 @d2 keep" in context
        and "erase @ID takes one of them off" in context
    )
    # The refused circle: its "done" did not count; the next turn says why and what to do.
    assert "done was not accepted" in seen[2][1] and "draw_limit: too many drawings" in seen[2][1]
    assert second[3] == "done"
    assert after == [], "clear emptied the list (the refused circle after it never showed)"


def test_one_kept_drawing_is_erased_by_its_id_and_the_rest_stay(monkeypatch):
    """Seen on a real PC: asked to erase one cross, the planner cleared the
    screen and drew the other eleven marks again; the last was over the limit
    of one reply, and "erased" was reported with a mark missing."""
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    cross = ["stroke 40 40 60 60 keep", "stroke 60 40 40 60 keep", "circle 100 20 8 @ring keep", 'done "Drew them."']
    planner(monkeypatch, [cross, ["erase @d1", "erase @d2", 'done "Erased the cross."']], seen)

    async def go():
        async with session() as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            first = await run(ws, "draw a cross and a ring")
            kept = list(s.kept_drawings)
            second = await run(ws, "erase the cross")
            return first, kept, second, list(s.kept_drawings)

    first, kept, second, after = asyncio.run(go())
    assert kept == ["stroke 40 40 60 60 @d1 keep", "stroke 60 40 40 60 @d2 keep", "circle 100 20 8 @ring keep"]
    assert second[0][:2] == ["erase @d1", "erase @d2"] and second[3] == "done"
    assert after == ["circle 100 20 8 @ring keep"], "a drawing with its own id keeps it, and stays"
    assert draw.DrawBudget().per_turn == 24


def test_a_drawing_over_the_limit_of_one_reply_does_not_count_as_done(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    many = [f"line {i + 1} 10 {i + 1} 80 keep" for i in range(25)]
    planner(monkeypatch, [many + ['done "Drew 25 lines."'], ["line 26 10 26 80 keep", 'done "Drew 25 lines."']], seen)

    async def go():
        async with session() as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            return await run(ws, "draw 25 lines"), list(s.kept_drawings)

    (lines, _, _, state), kept = asyncio.run(go())
    drawn = [x for x in lines if x.startswith("line ")]
    assert state == "done" and len(drawn) == 25 and len(kept) == 25
    assert "done was not accepted" in seen[1][1] and "too many drawings this turn (at most 24)" in seen[1][1]


def test_a_reply_written_as_tool_call_tags_is_still_read():
    """Seen on a real PC: the planner wrote a press as <invoke> tags, no line
    was a command and the turn was lost."""
    from kaarya.commands import LineParser

    p = LineParser(width=1280, height=720)
    text = (
        "There is already a WhatsApp tab open, so I'll switch to it.\n\n"
        '<invoke name="click">\n<parameter name="x">332</parameter>\n<parameter name="y">17</parameter>\n</invoke>\n'
        '\n<invoke name="wait">\n<parameter name="ms">1500</parameter>\n</invoke>\n'
        '<invoke name="type">\n<parameter name="text">hello there</parameter>\n</invoke>\n'
        '<invoke name="open">\n<parameter name="name">Notepad</parameter>\n</invoke>\n'
        "press ctrl+l\n"
    )
    got = [c.raw for c in p.feed(text)]
    assert got == ["click 332 17", "wait 1500", 'type "hello there"', 'open "Notepad"', "press ctrl+l"]
    assert p.prose == ["There is already a WhatsApp tab open, so I'll switch to it."]
    # Tags for something that is not a command are dropped like any prose.
    q = LineParser(width=1280, height=720)
    assert q.feed('<invoke name="launch_rocket">\n<parameter name="a">1</parameter>\n</invoke>\n') == []


def test_talk_that_was_not_for_the_assistant_shows_nothing():
    from kaarya.live.agent import DELEGATE_PROMPT, spoken

    assert not spoken("...") and not spoken(" . ") and not spoken("")
    assert spoken("YouTube खुल गया है।") and spoken("ठीक है") and spoken("OK")
    assert 'reply with only "..."' in DELEGATE_PROMPT and "never mention a planner" in DELEGATE_PROMPT


def test_the_fixed_prompt_is_cached_and_the_log_says_how_much():
    from kaarya.providers.base import StreamTiming

    msgs = [Message("system", "s"), Message("user", "u")]
    body = anthropic.build_payload("m", msgs, (), 600)
    assert body["system"] == [{"type": "text", "text": "s", "cache_control": {"type": "ephemeral"}}]
    assert "system" not in anthropic.build_payload("m", [Message("user", "u")], (), 600)
    assert StreamTiming().cached_tokens is None


def test_a_drawing_is_never_refused_because_the_screen_moved():
    from kaarya.server.dispatch import stale
    from test_server import frame as jpeg
    from kaarya.types import Frame

    def f(seq, t, color):
        return Frame(seq=seq, t=t, jpeg=jpeg(seq, color)[13:], width=128, height=96, meta={"display": 7})

    old, new = f(1, 0.0, "white"), f(2, 9.0, "black")
    circle = parse_line("circle 64 48 8 keep", width=128, height=96)
    click = parse_line("click 64 48", width=128, height=96)
    assert stale(click, old, new, 10.0) and not stale(circle, old, new, 10.0)
    # Nor a scroll: it presses nothing, and its own scrolling is what changed the screen.
    # Seen on a real PC: "keep scrolling down" was refused after four seconds.
    scroll = parse_line("scroll 64 48 0 120", width=128, height=96)
    assert not stale(scroll, old, new, 10.0)


# ------------------------------------------------------------------ thinking
def test_the_planner_can_be_told_how_much_to_think_and_a_refusal_turns_it_off(monkeypatch):
    msgs = [Message("system", "s"), Message("user", "u")]
    assert "output_config" not in anthropic.build_payload("m", msgs, (), 600)
    assert anthropic.build_payload("m", msgs, (), 4000, "medium")["output_config"] == {"effort": "medium"}
    assert "output_config" not in anthropic.build_payload("m", msgs, (), 600, "turbo"), "unknown value: left out"

    sent = []

    async def fake_sse(url, *, headers, payload, timing, base_url):
        sent.append(payload)
        if "output_config" in payload:
            raise ProviderError("HTTP 400 from api.anthropic.com: output_config: Extra inputs are not permitted")
        for ev in (
            {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "click 1 1\n"}},
            {"type": "message_stop"},
        ):
            yield ev

    monkeypatch.setattr(anthropic, "sse_json", fake_sse)
    monkeypatch.setattr(anthropic, "_NO_EFFORT", set())
    p = anthropic.AnthropicProvider("claude-sonnet-5-5", "k", "https://x/v1", effort="medium")

    async def text():
        return "".join([c async for c in p.stream(msgs)])

    assert asyncio.run(text()) == "click 1 1\n"
    assert ["output_config" in s for s in sent] == [True, False] and p.effort == ""
    assert asyncio.run(text()) == "click 1 1\n" and len(sent) == 3, "not asked for again"
    again = anthropic.AnthropicProvider("claude-sonnet-5-5", "k", "https://x/v1", effort="medium")
    assert again.effort == "", "nor by the next task's planner"

    async def other_error(url, *, headers, payload, timing, base_url):
        raise ProviderError("HTTP 529 from api.anthropic.com: overloaded")
        yield {}

    monkeypatch.setattr(anthropic, "sse_json", other_error)
    q = anthropic.AnthropicProvider("claude-haiku-5-5", "k", "https://x/v1", effort="low")
    with pytest.raises(ProviderError, match="529"):
        asyncio.run(_drain(q, msgs))
    assert q.effort == "low", "only a 400 turns it off"


async def _drain(p, msgs):
    return [c async for c in p.stream(msgs)]


# ------------------------------------------------------------------ scrolling
def test_keep_scrolling_is_one_steady_command_that_stop_ends(monkeypatch):
    hit = instant.match("Keep scrolling down.", platform="windows", drive=True, front="x - Brave (brave)")
    assert hit.kind == "autoscroll" and hit.dy == 1
    assert instant.match("keep scrolling up", platform="windows", drive=True).dy == -1
    lines = instant.plan(hit, 1280, 720)
    assert len(lines) == 80 and lines[:2] == ["scroll 640 360 0 120", "wait 250"]
    assert instant.match("scroll down", platform="windows", drive=True).kind == "scroll", "one scroll stays one"
    assert instant.match("keep scrolling", platform="macos", drive=True) is None


# ------------------------------------------------------------------ click by name
@pytest.mark.parametrize(
    "said, name",
    [
        ("click on Apps in Settings", "apps"),
        ("Click the Search button.", "search"),
        ("select the Apps tab", "apps"),
        ("click on Network and internet in Settings", "network internet"),
        ("click here", None),
        ("click Send", None),  # the planner's gate asks first
        ("click the Delete button", None),
        ("click on the first video", None),
        ("click on the Contoso email with subject Your Order Has Shipped", None),
    ],
)
def test_a_named_control_is_recognized(said, name):
    hit = instant.match(said, platform="windows", drive=True, front="Settings (SystemSettings)", elements=True)
    assert (hit.text if hit is not None and hit.kind == "element" else None) == name
    # Only where the client can list the front window's controls.
    off = instant.match(said, platform="windows", drive=True, front="Settings (SystemSettings)")
    assert off is None or off.kind != "element"


def test_one_control_of_that_name_is_picked_and_two_are_not():
    els = {e["n"]: e for e in ELEMENTS}
    assert instant.pick_element("search", els) == (90, 15)
    assert instant.pick_element("apps", els) == (40, 46), "the row, not the text inside it"
    assert instant.pick_element("show more", els) is None, "two of them: the model looks"
    assert instant.pick_element("subscribe", els) is None
    els[9] = {"n": 9, "role": "button", "title": "Search with your voice", "x": 100, "y": 10, "w": 10, "h": 10}
    assert instant.pick_element("search", els) == (90, 15), "the exact name wins"
    els[1]["enabled"] = False
    assert instant.pick_element("search", els) == (105, 15), "a disabled control is not clicked"


def test_click_by_name_runs_with_no_model_and_falls_back_to_the_planner(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [["click 20 64"], ['done "Clicked the first Show more."']], seen)

    async def go():
        async with session(names=True) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            s.cfg.front_elements = True
            one = await run(ws, "click on Apps in Settings")
            calls = len(seen)
            two = await run(ws, "click on show more")
            return one, calls, two

    one, calls, two = asyncio.run(go())
    assert one[0] == ["click 40 46"] and one[3] == "done" and calls == 0, "no model was called"
    assert one[2] == 1, "one look at the window's controls"
    assert [l for l in two[0] if not l.startswith("done")] == ["click 20 64"] and two[3] == "done"
    assert two[1] == [] and len(seen) >= 1, "two controls have that name: the planner chose"


# ------------------------------------------------------------------ finishing from the title
def test_wait_title_lets_a_reply_finish_without_a_second_look(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    monkeypatch.setattr("kaarya.server.dispatch.TITLE_SETTLE_S", 0.05)
    seen = []
    reply = ["press ctrl+l", 'wait title "YouTube" 3000', 'done "YouTube is open."']
    planner(monkeypatch, [reply, ['done "It did not load."']], seen)

    async def go(arrives):
        async with session() as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            if arrives:

                async def later():
                    await asyncio.sleep(0.6)
                    await send(ws, "client.state", **STATE, front_window="(3) YouTube - Brave (brave)")

                task = asyncio.create_task(later())
            out = await run(ws, "go to the video site", front="New Tab - Brave (brave)")
            if arrives:
                await task
            return out

    monkeypatch.setattr("kaarya.server.dispatch.TITLE_WAIT_CAP_S", 1.5)
    seen.clear()
    lines, errors, _q, state = asyncio.run(go(True))
    assert state == "done" and len(seen) == 1, "one planner turn: the title was the proof"
    assert "wait title" not in " ".join(lines), "the brain does the waiting; the client is not asked"
    seen.clear()
    lines, errors, _q, state = asyncio.run(go(False))
    assert len(seen) == 2, "the title never showed: done did not count, the planner looked again"
    assert "title_not_seen" in seen[1][1] and "New Tab - Brave" in seen[1][1]


def test_title_words_match_whole_words_in_any_case():
    from kaarya.server.dispatch import title_has

    assert title_has("(537) best 90s songs - YouTube - Brave (brave)", "YouTube")
    assert title_has("Paris weather - Search - Microsoft\u200b Edge (msedge)", "paris weather")
    assert not title_has("New Tab - Brave (brave)", "YouTube")
    assert not title_has(None, "YouTube") and not title_has("YouTube", "  ")


# ------------------------------------------------------------------ sites
def test_a_well_known_site_opens_in_a_new_tab_without_a_model(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [['done "asked the model"']], seen)

    async def go():
        async with session() as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            return await run(
                ws, "open YouTube", replies={'open "YouTube"': "open_not_found"}, front="New Tab - Brave (brave)"
            )

    lines, errors, _q, state = asyncio.run(go())
    assert lines == ['open "YouTube"', "press ctrl+t", 'type "youtube.com"', "press return"], lines
    assert state == "done" and errors == [] and seen == []
    assert instant.site_lines("contoso", "x - Brave (brave)", None) is None
    assert instant.site_lines("gmail", "Settings (SystemSettings)", ["Docs - Google Chrome (chrome)"]) == [
        'open "window chrome"',
        "press ctrl+t",
        'type "mail.google.com"',
        "press return",
    ]
    assert instant.site_lines("gmail", "Settings (SystemSettings)", ["Untitled - Notepad (Notepad)"]) is None


def test_a_turn_that_stays_silent_is_given_up_with_a_message(monkeypatch, capsys):
    """Seen on a real PC: twice the planner's first turn had sent nothing
    after 45 s, the screen did nothing, and no log said why."""
    monkeypatch.setattr(anthropic, "FIRST_TEXT_LIMIT_S", 0.4)
    monkeypatch.setattr(anthropic, "SLOW_NOTE_S", 0.1)

    async def slow(*_a, **_kw):
        yield {"type": "message_start", "message": {"usage": {"input_tokens": 5}}}
        yield {"type": "content_block_start", "content_block": {"type": "thinking"}}
        for _ in range(40):
            await asyncio.sleep(0.05)
            yield {"type": "ping"}

    async def quick(*_a, **_kw):
        yield {"type": "message_start", "message": {"usage": {"input_tokens": 5}}}
        yield {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "press k\n"}}
        await asyncio.sleep(0.6)  # a long answer is not cut off once it has started
        yield {"type": "content_block_delta", "delta": {"type": "text_delta", "text": 'done "ok"\n'}}
        yield {"type": "message_stop"}

    async def ask(events):
        monkeypatch.setattr(anthropic, "sse_json", events)
        p = anthropic.AnthropicProvider("claude-test", "k", "http://x")
        return "".join([c async for c in p.stream([Message("user", "u")])]), p.timing

    with pytest.raises(ProviderError, match="sent nothing to do in 0 s .it was still thinking.; say it again"):
        asyncio.run(ask(slow))
    said = capsys.readouterr().err
    assert "and nothing to do yet (thinking)" in said and "gave up after" in said
    text, timing = asyncio.run(ask(quick))
    assert text == 'press k\ndone "ok"\n' and timing.thought is False
