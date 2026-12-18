"""Expert knowledge for Windows: one guide per app, given only when it fits
the turn; the fixed instructions in the cached system prompt; instant
commands that belong to one app.

The user asked for a planner that works Windows and its apps "like an
expert": Excel formulas, Word, video and audio editors, the taskbar, running
apps. One long sheet for everything would be paid for on every turn, whatever
was on screen.
"""

import asyncio

import pytest

from kaarya import instant, windows_apps
from kaarya.brain import prompt
from kaarya.commands import Command, parse_line
from test_background_recovery import planner
from test_windows_smooth import run, session

YOUTUBE = "Lofi Beats to Study - Relaxing Piano (On pub \u2026 - YouTube - Brave (brave) [full screen]"
EXCEL = "Book1 - Excel (EXCEL)"
EXPLORER = "Voice automation - File Explorer (explorer)"
POWERPOINT = "Deck - PowerPoint (POWERPNT)"
NOTEPAD = "Untitled - Notepad (Notepad)"


def names(front, task=""):
    return [g.name for g in windows_apps.guides_for(front, task)]


def test_the_guide_fits_the_window_in_front_and_the_app_the_task_names():
    assert names(YOUTUBE, "pause") == ["YouTube", "Browser"], "the site first, then the browser"
    assert names(EXCEL, "put a sum formula in B10") == ["Excel"]
    assert names(NOTEPAD, "open Excel and make a table of expenses") == ["Excel", "Notepad"]
    assert names("Desktop (explorer)", "search for flights on google") == ["Browser", "File Explorer"]
    assert names("Timeline - DaVinci Resolve (Resolve)") == ["DaVinci Resolve"]
    assert names("song.aup3 - Audacity (Audacity)") == ["Audacity"]
    assert names("Camera (WindowsCamera)", "take a photo") == [], "no guide: nothing is added"
    assert names(None) == [] and names("") == []
    # "word" in a sentence is not Microsoft Word.
    assert names(NOTEPAD, "type the word hello") == ["Notepad"]
    assert names(NOTEPAD, "write a letter in Word") == ["Word", "Notepad"]
    assert len(windows_apps.guides_for(YOUTUBE, "gmail whatsapp excel word document")) == windows_apps.MAX_GUIDES


def test_office_software_beyond_microsoft_has_guides_too():
    """The user asked for the software an office worker uses day to day.
    Surveys put mail, Microsoft 365, Teams, Google Workspace and Slack on top;
    Tally is what an Indian accounts desk runs."""
    brave = "{} - Brave (brave)"
    assert names(brave.format("Budget - Google Sheets")) == ["Google Sheets", "Browser"]
    assert names(brave.format("Notes - Google Docs")) == ["Google Docs", "Browser"]
    assert names(brave.format("Pitch - Google Slides")) == ["Google Slides", "Browser"]
    assert names(brave.format("general (Channel) - Acme - Slack")) == ["Slack", "Browser"]
    assert names("general - Slack (slack)") == ["Slack"]
    assert names("TallyPrime (tally)") == ["TallyPrime"]
    assert names("Untitled-1 @ 100% (RGB/8) (Photoshop)") == ["Photoshop"]
    assert names("report.pdf - Adobe Acrobat Reader (Acrobat)") == ["PDF"]
    assert names(NOTEPAD, "save this page as a pdf") == ["PDF", "Notepad"]
    assert names(NOTEPAD, "take a screenshot of the chart") == ["Snipping Tool", "Notepad"]
    text = {g.name: g.text for g in windows_apps.GUIDES}
    assert "never accept (ctrl+a) a voucher the user did not ask to save" in text["TallyPrime"]
    assert "send only when they asked" in text["Slack"] and "only when the user asked" in text["Google Sheets"]
    for words in ("EVERYDAY JOBS", "Microsoft Print to PDF", "Extract All", "COMMAND SEARCH", "alt+q in Word"):
        assert words in prompt.WINDOWS_PLAYBOOK, words
    assert len(windows_apps.GUIDES) >= 35


def test_every_key_in_a_guide_is_one_the_planner_can_press():
    import re

    for g in windows_apps.GUIDES:
        assert 100 < len(g.text) < 3600, g.name
        assert g.programs or g.sites
        for key in re.findall(r"(?<![\w/.])((?:ctrl|alt|shift|win)\+[a-z0-9+\[\];=,.\\-]+)", g.text):
            while key[-1] in ".,;" and key[-2] != "+":
                key = key[:-1]  # the sentence's own punctuation, not a key
            one = key.replace("arrow", "down")
            assert isinstance(parse_line(f"press {one}", width=1280, height=720), Command), (g.name, one)


def test_excel_formulas_and_the_sensitive_apps_are_spelled_out():
    excel = next(g for g in windows_apps.GUIDES if g.name == "Excel").text
    for formula in (
        "=SUM(B2:B9)",
        "=XLOOKUP(E2,$A$2:$A$99,$B$2:$B$99)",
        "=VLOOKUP(E2,$A$2:$B$99,2,FALSE)",
        '=IF(B2>=50,"Pass","Fail")',
    ):
        assert formula in excel
    assert "never guess them" in excel and "=SEQUENCE(10,1,10,-1)" in excel
    # Seen on a real PC: every return inside the sheet asked the user for approval.
    assert "do not use press return" in excel and "entered with press tab" in excel
    # Seen on a real PC: it typed half, started over, cleared the cells with Delete (which asks the
    # user) and left the first cell of a column with another formula than the rest.
    for words in (
        "replaces what was in it",
        "once for every further row",
        "press ctrl+enter",
        "$C$2:$C$21",
        "after two tries, stop",
    ):
        assert words in excel, words
    text = {g.name: g.text for g in windows_apps.GUIDES}
    assert "only when they asked" in text["WhatsApp"] and "the user is asked first" in text["Gmail"]
    assert "never type into it" in text["Terminal"] and "only when the user asked" in text["Task Manager"]


def test_the_fixed_rules_are_cached_and_the_guide_comes_with_the_turn(monkeypatch):
    monkeypatch.setattr("kaarya.server.dispatch.FOCUS_REPORT_LAG_S", 0.3)
    seen = []
    planner(monkeypatch, [["press ctrl+g", 'done "ok"']], seen)

    async def go():
        async with session() as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            return await run(ws, "go to cell B7", front=EXCEL)

    asyncio.run(go())
    system, context = seen[0]
    assert prompt.WINDOWS_DRIVE_HINT in system and prompt.WINDOWS_PLAYBOOK in system
    assert prompt.WINDOWS_DRIVE_HINT not in context and prompt.WINDOWS_PLAYBOOK not in context
    assert "App guide (Excel): Go to a cell: click it" in context
    assert "App guide (YouTube)" not in context and "App guide" not in system.split("APP GUIDES")[0]
    # What the playbook now covers beyond the basics.
    for words in (
        "RUNNING APPS AND THE TASKBAR",
        'open "Device Manager"',
        'open "browser"',
        "DIALOGS AND FORMS",
        "APP GUIDES",
    ):
        assert words in prompt.WINDOWS_PLAYBOOK, words


def lines(text, front=None, focus_role=None):
    hit = instant.match(text, platform="windows", drive=True, front=front, focus_role=focus_role)
    return None if hit is None else instant.plan(hit, 1280, 720, (10, 10))


@pytest.mark.parametrize(
    "said, front, expected",
    [
        ("captions", YOUTUBE, ["press c"]),
        ("turn on the subtitles", YOUTUBE, ["press c"]),
        ("faster", YOUTUBE, ["press shift+."]),
        ("slow it down", YOUTUBE, ["press shift+,"]),
        ("rewind", YOUTUBE, ["press j"]),
        ("skip ahead", YOUTUBE, ["press l"]),
        ("replay", YOUTUBE, ["press 0"]),
        ("previous video", YOUTUBE, ["press shift+p"]),
        ("third tab", YOUTUBE, ["press ctrl+3"]),
        ("go to the last tab", YOUTUBE, ["press ctrl+9"]),
        ("open history", YOUTUBE, ["press ctrl+h"]),
        ("bookmark this page", YOUTUBE, ["press ctrl+d"]),
        ("private window", YOUTUBE, ["press ctrl+shift+n"]),
        ("incognito", "Start - Mozilla Firefox (firefox)", ["press ctrl+shift+p"]),
        ("new folder", EXPLORER, ["press ctrl+shift+n"]),
        ("rename this", EXPLORER, ["press f2"]),
        ("go up a folder", EXPLORER, ["press alt+up"]),
        ("properties", EXPLORER, ["press alt+return"]),
        ("next slide", POWERPOINT, ["press right"]),
        ("start the slideshow", POWERPOINT, ["press f5"]),
        ("new slide", POWERPOINT, ["press ctrl+m"]),
        ("new sheet", EXCEL, ["press shift+f11"]),
        ("bold", EXCEL, ["press ctrl+b"]),
        ("start menu", NOTEPAD, ["press win"]),
        ("emoji panel", NOTEPAD, ["press win+."]),
        ("show running apps", NOTEPAD, ["press win+tab"]),
        # The old ones still mean what they meant.
        ("forward", YOUTUBE, ["press alt+right"]),
        ("new tab", YOUTUBE, ["press ctrl+t"]),
        ("open downloads", YOUTUBE, ['open "downloads"']),
    ],
)
def test_an_apps_own_command_is_instant_in_that_app(said, front, expected):
    assert lines(said, front=front) == expected


@pytest.mark.parametrize(
    "said, front",
    [
        ("faster", NOTEPAD),
        ("captions", EXCEL),
        ("new folder", NOTEPAD),
        ("rename this", YOUTUBE),
        ("next slide", EXCEL),
        ("bold", NOTEPAD),
        ("third tab", NOTEPAD),
        ("new sheet", POWERPOINT),
    ],
)
def test_outside_its_app_the_same_words_go_to_the_planner(said, front):
    assert lines(said, front=front) is None


def test_a_one_letter_key_is_never_sent_into_a_text_box():
    assert lines("captions", front=YOUTUBE, focus_role="edit") is None
    assert lines("faster", front=YOUTUBE, focus_role="search") is None


def test_the_live_model_is_told_the_app_commands_in_the_words_that_work():
    import re

    from kaarya.live.agent import DELEGATE_PROMPT

    told = DELEGATE_PROMPT.split("only inside their own app, in exactly these words:")[1].split("Anything with more")[0]
    fronts = {"File Explorer": EXPLORER, "PowerPoint": POWERPOINT, "Excel": EXCEL, "Word, Excel and PowerPoint": EXCEL}
    for part in told.split(";"):
        app = re.match(r"\s*in ([A-Za-z, ]+?) \"", part).group(1)
        for said in re.findall(r'"([^"]+)"', part):
            assert lines(said, front=fronts[app]) is not None, (app, said)


def test_the_assistant_is_called_kaarya_where_the_user_meets_it():
    from kaarya.live.agent import DELEGATE_PROMPT

    assert DELEGATE_PROMPT.startswith("You are Kaarya")
    assert prompt.system_prompt(platform="windows").startswith("You are Kaarya")
    # Its own console window (the launcher's title) is never closed by "close this window".
    for title in ("Kaarya - LIVE mode with Sonnet (WindowsTerminal)", "Kaarya - LIVE mode (WindowsTerminal)"):
        assert lines("close this window", front=title) is None
    assert lines("close this window", front=NOTEPAD) == ["press alt+f4"]
    # Called by its name, old or new, the request is the same.
    assert lines("Kaarya, new tab", front=YOUTUBE) == ["press ctrl+t"]
    assert lines("hey kaarya, new tab", front=YOUTUBE) == ["press ctrl+t"]
