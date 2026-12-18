"""Instant commands: a small English grammar matched before any model call.

    open <app or folder>       -> open "<name>"
    scroll up|down [N]         -> scroll X Y 0 DY   (N notches of 3 lines, default 3)
    scroll down a [full] page | page down | scroll up 2 pages | half a page
                               -> scroll X Y 0 DY   (a page is 85% of the frame height)
    next tab | previous tab    -> press control+tab | press control+shift+tab
    zoom in | zoom out         -> press cmd+= | press cmd+-   (ctrl on Windows and Linux)
    press <key chord>          -> press <chord>
    click | double click | right click   -> at the pointer
    type <text>                -> type "<text>"
    again | a little more      -> within 15 s of a scroll: the same scroll
                                  (a little more: half of it)
    another page | one more page -> the same scroll again within 15 s, else one page down

On Windows in drive mode a second table (WINDOWS, below) covers what people
say most to a computer: pause, mute, volume up, full screen, go back, new
tab, close this window, minimize, snap left, show desktop, copy, undo. One
model step there costs 2 to 3 seconds; these run in a fraction of one.

A match becomes ordinary command lines. The session runs them through the
safety gate and its mode (dry-run, background, drive) exactly like lines a
model wrote. Anything else, including a phrase that only looks like one of
these ("open the settings and turn on dark mode", "type a reply to Anna"),
returns None and goes to the model as before. No model, network or key is
needed for a match.
"""

from __future__ import annotations

import math
import re
from dataclasses import dataclass

from .act.keys import parse_combo
from .platforms import resolve_platform
from .commands import MAX_TYPE_CHARS, quote

REPEAT_WINDOW_S = 15.0
AUTOSCROLL_PX, AUTOSCROLL_WAIT_MS, AUTOSCROLL_STEPS = 120, 250, 40
NOTCH_PX = 120  # one scroll notch: 3 lines of 40 px in screenshot space
DEFAULT_NOTCHES = 3
MAX_NOTCHES = 30
MAX_OPEN_CHARS = 60
PAGE_FRACTION = 0.85  # a page: this much of the frame height, so a little context stays
MAX_PAGES = 10

# Words that make a phrase a task for the model rather than an instant command.
_TASKY = re.compile(
    r"\b(and|then|in|into|on|onto|to|with|for|from|at|about|after|before|until|so|that|which|if)\b|[,;:!?]", re.I
)
_ARTICLE = re.compile(r"^(a|an|the|my|some|this|that|new)\b", re.I)
_OPEN_NAME = re.compile(r"^[\w .'&+~/-]+$")
# The assistant's name as people say it ("Kaarya", "hey Kaarya").
_POLITE = re.compile(r"^(?:please\s+|(?:hey\s+)?kaarya[,\s]+|can you\s+|could you\s+)+", re.I)
_SCROLL = re.compile(
    r"^scroll\s+(up|down)(?:\s+(?:by\s+)?(\d{1,3})(?:\s+(?:times|notches|steps|lines))?|\s+(a\s+(?:little\s+)?bit|a\s+little|a\s+lot|more))?$",
    re.I,
)
_NUM = {"a": 1, "one": 1, "1": 1, "two": 2, "three": 3, "four": 4, "five": 5}
_PAGE_SCROLL = re.compile(
    r"^(?:scroll|go|move)\s+(up|down)\s+(?:by\s+)?"
    r"(?:(half)\s+(?:a\s+|of\s+a\s+)?|(a|one|two|three|four|five|\d{1,2})\s+(?:full\s+|whole\s+|entire\s+)?)"
    r"(?:page|screen)s?$",
    re.I,
)
_PAGE_KEY = re.compile(r"^page\s+(up|down)$", re.I)
_ANOTHER_PAGE = re.compile(r"^(?:another|one\s+more|next)\s+(?:full\s+)?(?:page|screen)$|^another(?:\s+one)?$", re.I)
_TAB = re.compile(r"^(?:(?:go|switch)\s+to\s+)?(?:the\s+)?(next|previous|prev)\s+tab$", re.I)
_ZOOM = re.compile(r"^zoom\s+(in|out)$", re.I)
_CLICK = re.compile(r"^(double[\s-]?click|right[\s-]?click|click)(?:\s+(?:here|there|it|that))?$", re.I)
_REPEAT = re.compile(
    r"^(?:(again|once\s+more|one\s+more\s+time|keep\s+going|keep\s+scrolling|scroll\s+more|more)"
    r"|((?:a\s+)?(?:little|tiny|bit|wee)(?:\s+bit)?\s+more))$",
    re.I,
)


class InstantError(ValueError):
    """A matched command that cannot run here; the message is for the user."""


@dataclass(frozen=True)
class Intent:
    kind: str  # open | scroll | press | click | type | repeat | lines | autoscroll | element
    text: str = ""  # open: the name; type: the text
    keys: tuple[str, ...] = ()
    dx: int = 0
    dy: int = 0
    button: str = "left"
    count: int = 1
    scale: float = 1.0  # repeat: 1 = again, 0.5 = a little more
    pages: float = 0.0  # scroll: signed pages (down > 0); plan() turns it into pixels of the frame
    lines: tuple[str, ...] = ()  # lines: fixed command lines (the Windows table)


def _clean(text: str) -> str:
    s = text.strip().replace("’", "'")
    s = _POLITE.sub("", s)
    s = re.sub(r",?\s+please[.!]*$", "", s, flags=re.I)
    return s.rstrip(" .!").strip()


def _quoted(s: str) -> str | None:
    s = s.strip()
    if len(s) >= 2 and s[0] == s[-1] and s[0] in "\"'“":
        return s[1:-1]
    if len(s) >= 2 and s[0] == "“" and s[-1] == "”":
        return s[1:-1]
    return None


_THIS = r"(?: (?:this|the|that|my|it))?"
_PLACES = r"left|right|top left|top right|bottom left|bottom right|top|bottom|cent(?:er|re)"
_NAME = r"[a-z0-9][a-z0-9 .'+-]{1,38}?"
# Words that are never the name of an app or window in "close X", "switch to X".
_NOT_A_NAME = frozenset(
    "this that it the a an and or on to in at then with window windows tab tabs app video song music page file all "
    "everything here there up down back left right top bottom next previous last other one first second kaarya".split()
)


def _words(s: str) -> list[str]:
    return re.findall(r"[a-z0-9]+", s.lower())


def window_for(name: str, windows: list[str] | None, *, app_only: bool = False) -> str | None:
    """The words to write after `open "window ...` for the open window the
    user named, or None when client.state lists no such window (the model
    then works out what was meant).

    `windows` are client.state's open_windows: "title (program)". The name
    is first looked for as the app: the program, or the last part of the
    title ("... - Microsoft Edge"). Unless `app_only`, a window whose title
    has all of the words counts too.
    """
    want = _words(name)
    if not want or len(want) > 3 or any(w in _NOT_A_NAME for w in want) or not windows:
        return None
    by_title = None
    for label in windows:
        if not isinstance(label, str):
            continue
        label = label.removesuffix(" [minimized]")
        title, _, program = label.rpartition(" (")
        program = _words(program.rstrip(")"))
        app = _words(re.split(r" [-\u2013\u2014|] ", title)[-1]) if title else []
        has = lambda have: all(any(h.startswith(w) for h in have) for w in want)  # noqa: E731
        if has(program) or has(app):
            return " ".join(want)
        if by_title is None and has(_words(title)):
            by_title = " ".join(want)
    return None if app_only else by_title


# Windows, drive mode: (what was said, the lines). A string of lines is
# fixed; "media" and "full" depend on the front window (see _windows).
# Words in the title of the assistant's own console window (the launcher sets it).
OWN_WINDOW = ("kaarya",)
_BROWSER_WORDS = ("(brave)", "(chrome)", "(msedge)", "(firefox)", "(opera)", "(vivaldi)")
_OFFICE_WORDS = ("(winword)", "(excel)", "(powerpnt)")
_ORDINALS = ("first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth")
WINDOWS: list[tuple[re.Pattern, object]] = [
    (re.compile(p, re.I), lines)
    for p, lines in [
        (
            rf"(?:pause|unpause|resume|play){_THIS}(?: (?:video|music|song|audio|playback))?|play pause|stop{_THIS} (?:video|music|song|audio|playback)",
            "media",
        ),
        (rf"(?:un)?mute{_THIS}(?: (?:sound|volume|audio|video))?", ["press mute"]),
        (
            r"(?:turn |make |put )?(?:the )?(?:volume|sound) (?:up|louder|higher)|(?:turn|make) it (?:up|louder)|louder|(?:increase|raise|turn up) (?:the )?(?:volume|sound)",
            ["press volumeup"] * 5,
        ),
        (
            r"(?:turn |make |put )?(?:the )?(?:volume|sound) (?:down|lower|quieter|softer)|(?:turn|make) it (?:down|quieter|lower)|quieter|(?:decrease|reduce|lower|turn down) (?:the )?(?:volume|sound)",
            ["press volumedown"] * 5,
        ),
        (
            rf"(?:(?:go|open|play|switch|make it|put it|watch){_THIS} ?)?(?:in |into |to |on )?full ?screen(?: mode)?",
            "full",
        ),
        (r"(?:exit|leave|close|stop) full ?screen(?: mode)?", "unfull"),
        (r"(?:go )?back|go back (?:a|one) page|previous page", ["press alt+left"]),
        (r"(?:go )?forward|go forward (?:a|one) page", ["press alt+right"]),
        (rf"(?:refresh|reload){_THIS}(?: page| tab)?", ["press f5"]),
        (r"(?:open )?(?:a )?new tab", ["press ctrl+t"]),
        (r"close (?:this |the |that |current )?tab", ["press ctrl+w"]),
        (r"reopen (?:the |that |my )?(?:last |closed )*tab", ["press ctrl+shift+t"]),
        (r"(?:open )?(?:a )?new window", ["press ctrl+n"]),
        (r"close (?:this|the|that|current) window", ["press alt+f4"]),
        (rf"minimi[sz]e{_THIS}(?: window)?", ['open "snap minimize"']),
        (rf"maximi[sz]e{_THIS}(?: window)?", ['open "snap maximize"']),
        (
            rf"(?:snap|move|put|dock|place){_THIS}(?: window)?(?: to| on| in| at)?(?: the)? ({_PLACES})(?: half| side| corner| quarter)?(?: of the screen)?",
            "snap",
        ),
        (r"show (?:the |my )?desktop", ["press win+d"]),
        (r"switch (?:the )?window|(?:previous|last|other) window|alt tab", ["press alt+tab"]),
        (rf"copy{_THIS}", ["press ctrl+c"]),
        (rf"paste{_THIS}", ["press ctrl+v"]),
        (rf"cut{_THIS}", ["press ctrl+x"]),
        (rf"undo{_THIS}", ["press ctrl+z"]),
        (rf"redo{_THIS}", ["press ctrl+y"]),
        (r"select all|select everything", ["press ctrl+a"]),
        (rf"save{_THIS}(?: file| document)?", ["press ctrl+s"]),
        (r"(?:take )?(?:a )?screen ?shot", ["press win+shift+s"]),
        (r"next video|play (?:the )?next(?: video| one)?", "next"),
        # Seen on a real PC: "set volume to 50%" took the planner 7 steps and
        # 16 s of dragging a slider. The client sets the speakers in one call.
        (
            r"(?:(?:set|turn|put|make|change) )?(?:the )?(?:volume|sound)(?: level)?(?: up| down)?(?: to| at)? (\d{1,3}) ?(?:%|percent)?",
            "volume",
        ),
        (
            r"(?:(?:set|turn|put|make) )?(?:the )?(?:volume|sound) (?:to |at )?(?:max|maximum|full)|(?:max|full) volume",
            ['open "volume 100"'],
        ),
        (r"close all (?:the |my |these )?tabs|close every tab", "all_tabs"),
        (r"reset (?:the )?zoom|zoom (?:to )?(?:100 ?%|normal)|actual size|normal size", ["press ctrl+0"]),
        (r"(?:scroll|go|jump) to (?:the )?(?:very )?top(?: of (?:the |this )?page)?", ["press ctrl+home"]),
        (r"(?:scroll|go|jump) to (?:the )?(?:very )?(?:bottom|end)(?: of (?:the |this )?page)?", ["press ctrl+end"]),
        (r"find(?: on| in)?(?: this| the)? page|search(?: on| in)? (?:this|the) page", ["press ctrl+f"]),
        (rf"print{_THIS}(?: page| document| file)?", ["press ctrl+p"]),
        (r"(?:show )?(?:the )?task manager", ['open "Task Manager"']),
        (r"(?:open |show )?(?:the )?clipboard(?: history)?", ["press win+v"]),
        (r"(?:open |show )?(?:the )?(?:quick settings|action center)", ["press win+a"]),
        (r"(?:open |show )?(?:the |my )?notifications", ["press win+n"]),
        (r"(?:show )?all (?:my |the )?windows|task view", ["press win+tab"]),
        # Seen on a real PC: for "keep scrolling" the live model sent "scroll
        # down" fourteen times in a row. One command scrolls steadily until
        # the user says stop or touches the mouse.
        (
            r"(?:keep|continue|start|go on) scrolling(?: (down|up))?(?: slowly)?|auto ?scroll(?: (down|up))?|scroll (down|up) (?:slowly|continuously|non ?stop)|keep (?:on )?going (down|up)",
            "autoscroll",
        ),
        (
            r"(?:clear|remove|erase|wipe)(?: all)?(?: the| my)? (?:drawings?|annotations?|marks?|markings?|shapes|notes on (?:the )?screen)(?: (?:on|from) (?:the )?screen)?",
            ["clear"],
        ),
        # Keys of one app: they run only while that app is in front (`front`
        # words), and one-letter keys only while no text box has the keyboard
        # (`page`). Anywhere else the request goes to the planner.
        (
            r"(?:open |show )?(?:the |my )?(?:browser |browsing )?history",
            dict(front=_BROWSER_WORDS, lines=["press ctrl+h"]),
        ),
        (r"bookmark (?:this|the)(?: page| site| tab)?", dict(front=_BROWSER_WORDS, lines=["press ctrl+d"])),
        (
            r"(?:open )?(?:a )?(?:new )?(?:private|incognito)(?: window| tab| mode)?",
            dict(front=_BROWSER_WORDS, lines=["press ctrl+shift+n"], firefox=["press ctrl+shift+p"]),
        ),
        (r"(?:go to |click |select )?(?:the )?address bar", dict(front=_BROWSER_WORDS, lines=["press ctrl+l"])),
        (r"(?:show |open )(?:the |my )?downloads (?:page|list)", dict(front=_BROWSER_WORDS, lines=["press ctrl+j"])),
        (
            r"(?:(?:go|switch) to |open )?(?:the )?(first|second|third|fourth|fifth|sixth|seventh|eighth|last) tab",
            "tab_n",
        ),
        (
            r"(?:turn )?(?:on |off )?(?:the )?(?:captions|subtitles)(?: on| off)?",
            dict(front=("youtube",), page=True, lines=["press c"]),
        ),
        (r"theat(?:er|re) mode", dict(front=("youtube",), page=True, lines=["press t"])),
        (r"mini ?player", dict(front=("youtube",), page=True, lines=["press i"])),
        (
            r"(?:skip|jump|fast) (?:ahead|forward)(?: (?:by )?(?:10|ten) seconds)?|forward (?:by )?(?:10|ten) seconds|skip (?:10|ten) seconds",
            dict(front=("youtube",), page=True, lines=["press l"]),
        ),
        (
            r"rewind(?: (?:by )?(?:10|ten) seconds)?|(?:go |jump |skip )?back (?:by )?(?:10|ten) seconds",
            dict(front=("youtube",), page=True, lines=["press j"]),
        ),
        (
            r"(?:play |make it |go )?faster|speed (?:it )?up|increase (?:the )?(?:playback )?speed",
            dict(front=("youtube",), page=True, lines=["press shift+."]),
        ),
        (
            r"(?:play |make it |go )?slower|slow (?:it )?down|decrease (?:the )?(?:playback )?speed",
            dict(front=("youtube",), page=True, lines=["press shift+,"]),
        ),
        (
            r"previous video|play (?:the )?previous(?: video| one)?",
            dict(front=("youtube",), page=True, lines=["press shift+p"]),
        ),
        (
            r"(?:restart|replay)(?: (?:the|this) video)?|(?:play|start)(?: it| the video)? from the (?:beginning|start)",
            dict(front=("youtube",), page=True, lines=["press 0"]),
        ),
        (r"(?:create |make |add )?(?:a )?new folder", dict(front=("(explorer)",), lines=["press ctrl+shift+n"])),
        (r"rename(?: (?:this|it|that|the file|the folder))?", dict(front=("(explorer)",), lines=["press f2"])),
        (
            r"(?:go )?up (?:one |a )?(?:folder|level)|(?:go to )?(?:the )?parent folder",
            dict(front=("(explorer)",), lines=["press alt+up"]),
        ),
        (r"(?:show |open )?(?:the )?properties", dict(front=("(explorer)",), lines=["press alt+return"])),
        (r"details view|(?:show|view)(?: as)? details", dict(front=("(explorer)",), lines=["press ctrl+shift+6"])),
        (r"large icons(?: view)?", dict(front=("(explorer)",), lines=["press ctrl+shift+2"])),
        (r"next slide", dict(front=("(powerpnt)",), lines=["press right"])),
        (r"previous slide|(?:go )?back (?:a|one) slide", dict(front=("(powerpnt)",), lines=["press left"])),
        (r"(?:add |insert )?(?:a )?new slide", dict(front=("(powerpnt)",), lines=["press ctrl+m"])),
        (
            r"(?:start|begin|play|run)(?: the| my)? (?:slide ?show|presentation)",
            dict(front=("(powerpnt)",), lines=["press f5"]),
        ),
        (
            r"(?:end|stop|exit)(?: the| my)? (?:slide ?show|presentation)",
            dict(front=("(powerpnt)",), lines=["press escape"]),
        ),
        (r"(?:add |insert )?(?:a )?new sheet", dict(front=("(excel)",), lines=["press shift+f11"])),
        (r"next sheet", dict(front=("(excel)",), lines=["press ctrl+pagedown"])),
        (r"previous sheet", dict(front=("(excel)",), lines=["press ctrl+pageup"])),
        (r"(?:make (?:it|this|that) )?bold", dict(front=_OFFICE_WORDS, lines=["press ctrl+b"])),
        (r"(?:make (?:it|this|that) )?italics?", dict(front=_OFFICE_WORDS, lines=["press ctrl+i"])),
        (r"(?:make (?:it|this|that) )?underlined?", dict(front=_OFFICE_WORDS, lines=["press ctrl+u"])),
        (r"(?:open |show )?(?:the )?start menu", ["press win"]),
        (r"(?:open |show )?(?:the )?emoji(?:s| panel| picker| keyboard)?", ["press win+."]),
        (r"(?:open |show )?(?:the )?run (?:box|dialog|window)", ["press win+r"]),
        (
            r"(?:show |see |check )(?:me )?(?:the |my |all )?(?:running|open) (?:apps|applications|programs|windows)|(?:running|open) apps",
            ["press win+tab"],
        ),
        # With an app or window the user names. Seen on a real PC: "maximize
        # Brave" was sent as "maximize" and maximized Settings, which was in
        # front. These run only when client.state lists such a window.
        (rf"(maximi[sz]e|minimi[sz]e) (?:the |my )?({_NAME})(?: window| app| browser)?", "named_size"),
        (
            rf"(?:switch|go|change|jump|move)(?: back| over)? to (?:the |my )?({_NAME})(?: window| app| browser)?|(?:show|bring up|bring|open up) (?:me )?(?:the |my )?({_NAME})(?: window| app| browser)?(?: to (?:the )?front)?|bring (?:the |my )?({_NAME}) to (?:the )?front",
            "named_front",
        ),
        (rf"(?:close|quit|exit) (?:the |my )?({_NAME})(?: window| app| browser)?", "named_close"),
        (
            rf"(?:snap|move|put|dock|place) (?:the |my )?({_NAME})(?: window| app| browser)?(?: to| on| in| at)(?: the)? ({_PLACES})(?: half| side| corner| quarter)?(?: of the screen)?",
            "named_snap",
        ),
    ]
]
# Programs where ctrl+shift+w closes the window with all of its tabs.
_BROWSERS = ("brave", "chrome", "edge", "firefox", "opera", "vivaldi")
# Focus roles that mean typed keys become text: a one-letter shortcut (k, f)
# must not be sent there.
_TEXT_ROLES = {"field", "edit", "combo", "combobox", "search", "text"}
# Players where Space plays and pauses (anywhere else it types a space).
_PLAYERS = ("(spotify)", "(vlc)", "(microsoft.media.player)", "(wmplayer)", "(music.ui)")


def _is_youtube(front: str | None) -> bool:
    """YouTube in a browser. Found by review: a Word file "YouTube
    script.docx" or a Notepad file "youtube notes.txt" got YouTube's
    one-letter keys (pause gave `press k`)."""
    where = (front or "").lower()
    return "youtube" in where and any(b in where for b in _BROWSER_WORDS)


# "Click Subscribe", "click on the Apps tab in Settings": the control's name,
# found in the front window's own list of controls (pick_element), with no
# model call. Idea from Opensky, which looks a named control up locally first.
_CLICK_NAMED = re.compile(
    r"(?:click|tap|select|choose)(?: on)?(?: the)? (.{2,60}?)(?: button| tab| link| option| icon| item| menu)?"
    r"(?: (?:in|on|of|from) (?:the |my )?[a-z0-9 ]{2,30})?",
    re.I,
)
_FILLER = frozenset("the a an and of on in to button tab link option icon item menu".split())
_CONTROL_ROLES = frozenset("button link tab menuitem checkbox radio combobox field row cell".split())
_NOT_A_CONTROL = frozenset("here there it this that first second third last next previous one screen video".split())
# A control that sends, pays or deletes is never clicked from its name alone:
# the planner takes it, and its safety gate asks the user first.
_RISKY = frozenset(
    "send submit post publish pay buy purchase order checkout confirm delete remove erase discard uninstall format "
    "reset transfer donate subscribe unsubscribe accept agree allow install sign log shutdown restart".split()
)


def named_click(low: str) -> str | None:
    """The control's name in "click NAME", or None when it is not that."""
    m = _CLICK_NAMED.fullmatch(low)
    if not m:
        return None
    want = [w for w in _words(m.group(1)) if w not in _FILLER]
    if not want or len(want) > 5 or any(w in _NOT_A_CONTROL or w in _RISKY for w in want):
        return None
    return " ".join(want)


def pick_element(name: str, elements: dict) -> tuple[int, int] | None:
    """The centre of the one control called `name` among `elements` (an
    element table's: role, title/label, x, y, w, h), or None when none or
    more than one fits; the model then looks at the screen instead.

    An exact name beats a name that starts with the words, which beats one
    that merely has them; a real control beats plain text of the same name.
    """
    from .commands import element_name

    want = [w for w in _words(name) if w not in _FILLER]
    if not want:
        return None
    found: list[tuple[int, int, tuple[int, int]]] = []  # (tier, not a control, centre)
    for el in elements.values():
        if el.get("enabled") is False or el.get("role") == "document":
            continue
        have = [w for w in _words(element_name(el)) if w not in _FILLER]
        if not have:
            continue
        if have == want:
            tier = 0
        elif have[: len(want)] == want and len(have) <= len(want) + 3:
            tier = 1
        elif len(have) <= len(want) + 3 and all(any(h.startswith(w) for h in have) for w in want):
            tier = 2
        else:
            continue
        centre = (el["x"] + el["w"] // 2, el["y"] + el["h"] // 2)
        found.append((tier, 0 if el.get("role") in _CONTROL_ROLES else 1, centre))
    if not found:
        return None
    best = min(f[:2] for f in found)
    spots: list[tuple[int, int]] = []
    for tier, plain, centre in found:
        # A link and the text inside it are one thing to click, not two.
        if (tier, plain) == best and not any(abs(centre[0] - s[0]) < 48 and abs(centre[1] - s[1]) < 24 for s in spots):
            spots.append(centre)
    return spots[0] if len(spots) == 1 else None


# Websites people open by name. "Open YouTube" is no app on most PCs: the
# address goes into a new tab of the browser that is open.
SITES = {
    "youtube": "youtube.com",
    "gmail": "mail.google.com",
    "google": "google.com",
    "google maps": "maps.google.com",
    "maps": "maps.google.com",
    "google drive": "drive.google.com",
    "drive": "drive.google.com",
    "google docs": "docs.google.com",
    "google sheets": "sheets.google.com",
    "google calendar": "calendar.google.com",
    "whatsapp web": "web.whatsapp.com",
    "facebook": "facebook.com",
    "instagram": "instagram.com",
    "twitter": "x.com",
    "linkedin": "linkedin.com",
    "amazon": "amazon.in",
    "flipkart": "flipkart.com",
    "netflix": "netflix.com",
    "hotstar": "hotstar.com",
    "chatgpt": "chatgpt.com",
    "claude": "claude.ai",
    "github": "github.com",
    "wikipedia": "wikipedia.org",
    "reddit": "reddit.com",
}


def site_lines(name: str, front: str | None, windows: list[str] | None) -> list[str] | None:
    """The lines that open a well-known site in a new tab of a browser that
    is open, or None (not such a site, or no browser window is open)."""
    site = SITES.get(" ".join(_words(name)))
    if not site:
        return None
    lines = ["press ctrl+t", f'type "{site}"', "press return"]
    if any(b in (front or "").lower() for b in _BROWSERS):
        return lines
    for label in windows or []:
        program = str(label).removesuffix(" [minimized]").rpartition(" (")[2].rstrip(")").lower()
        for b in _BROWSERS:
            if b in program:
                return [f'open "window {b}"', *lines]
    return None


def _windows(low: str, front: str | None, focus_role: str | None, windows: list[str] | None = None) -> Intent | None:
    for pattern, lines in WINDOWS:
        m = pattern.fullmatch(low)
        if not m:
            continue
        if isinstance(lines, str) and lines.startswith("named_"):
            groups = [g for g in m.groups() if g]
            if lines == "named_size":
                name, then = groups[1], f'open "snap {"maximize" if groups[0].startswith("max") else "minimize"}"'
            elif lines == "named_snap":
                name, then = groups[0], f'open "snap {groups[1]}"'
            elif lines == "named_close":
                name, then = groups[0], "press alt+f4"
            else:
                name, then = groups[0], None
            # Closing takes the app itself; a page that only mentions the word is not it.
            found = window_for(name, windows, app_only=lines == "named_close")
            if found is None:
                continue
            return Intent("lines", lines=tuple(x for x in (f'open "window {found}"', then) if x))
        if isinstance(lines, dict):
            where = (front or "").lower()
            if not any(w in where for w in lines["front"]):
                continue  # not that app: the planner works out what is meant
            if "youtube" in lines["front"] and not _is_youtube(front):
                continue
            if lines.get("page") and (focus_role or "").lower() in _TEXT_ROLES:
                return None  # a one-letter key would be typed as text: the model looks first
            keys = lines["firefox"] if "firefox" in lines and "(firefox)" in where else lines["lines"]
            return Intent("lines", lines=tuple(keys))
        if lines == "tab_n":
            if not any(w in (front or "").lower() for w in _BROWSER_WORDS):
                continue
            n = 9 if m.group(1).lower() == "last" else _ORDINALS.index(m.group(1).lower()) + 1
            return Intent("lines", lines=(f"press ctrl+{n}",))
        if isinstance(lines, list):
            if "press alt+f4" in lines and any(own in (front or "").lower() for own in OWN_WINDOW):
                return None  # never Kaarya's own window
            if "press alt+f4" in lines and (not front or front.lower().startswith(("program manager", "desktop ("))):
                return None  # the desktop: Alt+F4 there opens Shut Down Windows
            return Intent("lines", lines=tuple(lines))
        if lines == "snap":
            return Intent("lines", lines=(f'open "snap {m.group(1)}"',))
        if lines == "autoscroll":
            up = "up" in [g for g in m.groups() if g]
            return Intent("autoscroll", dy=-1 if up else 1)
        if lines == "volume":
            level = int(m.group(1))
            return Intent("lines", lines=(f'open "volume {level}"',)) if level <= 100 else None
        if lines == "all_tabs":
            # Only where the shortcut means that: in a browser that is in front.
            if any(b in (front or "").lower() for b in _BROWSERS):
                return Intent("lines", lines=("press ctrl+shift+w",))
            return None
        # YouTube's own keys work only when the page, not a text box, has the keyboard.
        youtube = _is_youtube(front)
        if youtube and (focus_role or "").lower() in _TEXT_ROLES:
            return None  # the model looks first
        if lines == "media":
            if youtube:
                return Intent("lines", lines=("press k",))
            # Space plays and pauses only in a player; in Word or a chat it types a space.
            if any(p in (front or "").lower() for p in _PLAYERS) and (focus_role or "").lower() not in _TEXT_ROLES:
                return Intent("lines", lines=("press space",))
            return None
        # "Full screen" for a video is the player's own; for any other
        # window people mean as big as it goes. Seen on a real PC: F11 hid
        # the browser's tabs and address bar, and the user had to say
        # "maximize" after it, twice.
        covering = (front or "").endswith("[full screen]")
        if lines == "full":
            if youtube:
                return Intent("lines", lines=("press f",))
            return Intent("lines", lines=("press f11",) if covering else ('open "snap maximize"',))
        if lines == "unfull":
            if youtube:
                # Escape leaves the player's full screen and does nothing otherwise.
                return Intent("lines", lines=("press f",) if covering else ("press escape",))
            # Nothing is full screen as far as the client can tell: the model looks.
            return Intent("lines", lines=("press f11",)) if covering else None
        if lines == "next":
            return Intent("lines", lines=("press shift+n",)) if youtube else None
    return None


def match(
    text: str,
    *,
    last_scroll: tuple[float, int, int] | None = None,
    now: float | None = None,
    platform: str | None = None,
    drive: bool = False,
    front: str | None = None,
    focus_role: str | None = None,
    windows: list[str] | None = None,
    elements: bool = False,
) -> Intent | None:
    """The instant command `text` asks for, or None (send it to the model).

    `last_scroll` is (time, dx, dy) of the last scroll that ran in this
    session; "again" and "a little more" match only within 15 s of it.
    `platform` (session.create; None: the brain's own OS): zoom uses ctrl off macOS.
    """
    if not isinstance(text, str) or "\n" in text.strip() or len(text) > MAX_TYPE_CHARS + 16:
        return None
    s = _clean(text)
    if not s:
        return None
    low = s.lower()
    verb, _, rest = s.partition(" ")
    verb = verb.lower()
    rest = rest.strip()

    # `drive`: these press keys in whatever window is in front, which only
    # drive mode does. `front` and `focus_role` come from the client's state.
    if drive and platform == "windows":
        hit = _windows(re.sub(r"\s+", " ", low), front, focus_role, windows)
        if hit is not None:
            return hit
        # `elements`: the client can list the front window's controls (click by name).
        if elements and (name := named_click(re.sub(r"\s+", " ", low))):
            return Intent("element", text=name)

    if verb == "type" and rest:
        q = _quoted(rest)
        if q is not None:
            body = q
        else:
            # Unquoted: literal text only when it does not read like a task
            # ("type a reply to Anna" goes to the model; quote it to type it).
            body = rest
            if _ARTICLE.match(body) or _TASKY.search(body):
                return None
        if not body or len(body) > MAX_TYPE_CHARS or "\n" in body or not body.isprintable():
            return None
        return Intent("type", text=body)

    if verb == "open" and rest:
        name = re.sub(r"^(the|my)\s+", "", rest, flags=re.I).strip()
        name = re.sub(r"\s+(app|application)$", "", name, flags=re.I).strip()
        name = re.sub(r"\s+folder$", "", name, flags=re.I).strip()
        if (
            not name
            or len(name) > MAX_OPEN_CHARS
            or len(name.split()) > 4
            or not _OPEN_NAME.match(name)
            or _ARTICLE.match(name)
            or _TASKY.search(name)
            or name.lower() in {"tab", "window", "it", "this", "that", "up", "a new tab", "new tab"}
        ):
            return None
        return Intent("open", text=name)

    m = _SCROLL.match(low)
    if m:
        sign = 1 if m.group(1) == "down" else -1
        notches = DEFAULT_NOTCHES
        if m.group(2):
            notches = int(m.group(2))
            if not 1 <= notches <= MAX_NOTCHES:
                return None
        elif m.group(3):
            word = m.group(3)
            notches = 8 if "lot" in word else DEFAULT_NOTCHES if word == "more" else 1
        return Intent("scroll", dy=sign * notches * NOTCH_PX)

    m = _PAGE_SCROLL.match(low)
    if m:
        sign = 1 if m.group(1) == "down" else -1
        if m.group(2):
            return Intent("scroll", pages=sign * 0.5)
        n = _NUM.get(m.group(3)) or int(m.group(3))
        if not 1 <= n <= MAX_PAGES:
            return None
        return Intent("scroll", pages=float(sign * n))

    m = _PAGE_KEY.match(low)
    if m:
        return Intent("scroll", pages=1.0 if m.group(1) == "down" else -1.0)

    if _ANOTHER_PAGE.match(low):
        if last_scroll is not None and now is not None:
            t, dx, dy = last_scroll
            if 0 <= now - t <= REPEAT_WINDOW_S and (dx or dy):
                return Intent("repeat", dx=dx, dy=dy)
        if low.startswith("another") and "page" not in low and "screen" not in low:
            return None  # a bare "another" means nothing without a scroll just before
        return Intent("scroll", pages=1.0)

    m = _TAB.match(low)
    if m:
        keys = ("control", "tab") if m.group(1) == "next" else ("control", "shift", "tab")
        return Intent("press", keys=keys)

    m = _ZOOM.match(low)
    if m:
        shortcut = "cmd" if resolve_platform(platform) == "macos" else "control"  # ctrl on Windows and Linux
        return Intent("press", keys=(shortcut, "=") if m.group(1) == "in" else (shortcut, "-"))

    if verb == "press" and rest:
        chord = re.sub(r"^(the\s+)", "", rest, flags=re.I)
        chord = re.sub(r"\s+(key|keys)$", "", chord, flags=re.I).strip()
        words = chord.replace("+", " ").split()
        if not words or len(words) > 5:
            return None
        keys = parse_combo("+".join(words))
        if keys is None:
            return None
        return Intent("press", keys=tuple(keys))

    m = _CLICK.match(low)
    if m:
        word = m.group(1).replace("-", "").replace(" ", "")
        if word == "doubleclick":
            return Intent("click", count=2)
        if word == "rightclick":
            return Intent("click", button="right")
        return Intent("click")

    m = _REPEAT.match(low)
    if m and last_scroll is not None and now is not None:
        t, dx, dy = last_scroll
        if 0 <= now - t <= REPEAT_WINDOW_S and (dx or dy):
            return Intent("repeat", dx=dx, dy=dy, scale=0.5 if m.group(2) else 1.0)
    return None


def _scaled(v: int, k: float) -> int:
    """`v` times `k`, at least one 40 px line, same direction."""
    if not v:
        return 0
    return int(math.copysign(max(40, round(abs(v) * k)), v))


def plan(intent: Intent, width: int, height: int, pointer: tuple[int, int] | None = None) -> list[str]:
    """Command lines for `intent` on a frame of `width` x `height` pixels.

    `pointer` is the user's pointer in that frame's pixels, or None when it
    is unknown or outside the frame. Scrolls land at the pointer when known
    (the pointer then does not jump), else at the frame centre. A click
    needs the pointer.
    """
    if width <= 0 or height <= 0:
        raise InstantError("no screen frame yet")
    if pointer is not None and not (0 <= pointer[0] < width and 0 <= pointer[1] < height):
        pointer = None
    x, y = pointer if pointer is not None else (width // 2, height // 2)
    k = intent.kind
    if k == "lines":
        return list(intent.lines)
    if k == "scroll":
        dy = intent.dy
        if intent.pages:
            dy = int(math.copysign(max(NOTCH_PX, round(abs(intent.pages) * height * PAGE_FRACTION)), intent.pages))
        return [f"scroll {x} {y} {intent.dx} {dy}"]
    if k == "autoscroll":
        # About 20 seconds of steady scrolling; "stop" or a touch of the mouse ends it sooner.
        step = [f"scroll {x} {y} 0 {AUTOSCROLL_PX * intent.dy}", f"wait {AUTOSCROLL_WAIT_MS}"]
        return step * AUTOSCROLL_STEPS
    if k == "repeat":
        return [f"scroll {x} {y} {_scaled(intent.dx, intent.scale)} {_scaled(intent.dy, intent.scale)}"]
    if k == "press":
        return ["press " + "+".join(intent.keys)]
    if k == "type":
        return ["type " + quote(intent.text)]
    if k == "open":
        return ["open " + quote(intent.text)]
    if k == "click":
        if pointer is None:
            raise InstantError(
                "Point at what to click, then hold the talk keys and say “click”: "
                "the pointer is not over the screen Kaarya sees."
            )
        if intent.count == 2:
            return [f"double {x} {y}"]
        return [f"click {x} {y}" + (" right" if intent.button == "right" else "")]
    raise InstantError(f"unknown instant command {k!r}")


def pointer_in_frame(gx: float, gy: float, frame, displays: dict) -> tuple[int, int] | None:
    """Global Quartz point -> pixels of `frame`, or None when outside it.

    A cropped frame (target-app capture) carries `region` [x, y, w, h] in
    global points; a whole-display frame maps through its display's origin
    and size from `session.create`.
    """
    if not (isinstance(gx, (int, float)) and isinstance(gy, (int, float)) and math.isfinite(gx) and math.isfinite(gy)):
        return None
    region = frame.meta.get("region")
    if isinstance(region, list) and len(region) == 4 and all(isinstance(v, (int, float)) for v in region):
        ox, oy, w_pt, h_pt = region
    else:
        d = displays.get(frame.meta.get("display"))
        if not d:
            return None
        try:
            ox, oy = float(d["origin"][0]), float(d["origin"][1])
            w_pt, h_pt = float(d["width_pt"]), float(d["height_pt"])
        except (KeyError, IndexError, TypeError, ValueError):
            return None
    if not (w_pt > 0 and h_pt > 0):
        return None
    lx, ly = gx - ox, gy - oy
    if not (0 <= lx < w_pt and 0 <= ly < h_pt):
        return None
    return int(lx * frame.width / w_pt), int(ly * frame.height / h_pt)
