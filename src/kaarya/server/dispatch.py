"""Per-run bridge from the streaming planner to an acknowledging client."""

import asyncio
import base64
import time
import uuid
from io import BytesIO

from PIL import Image, ImageChops
from .. import draw, windows_apps
from ..act.quartz import DryRunBackend
from ..act.executor import Executor, ExecResult
from ..brain.loop import FOCUS_WAIT_S, Brain
from ..clock import ActionTiming
from ..commands import COORD_VERBS, ELEMENT_REF_VERBS, GUIDE_VERBS, MUTATING, Command, describe_command, parse_line
from ..elements import _clean_text
from ..safety.gate import MODIFIER_KEYS, SafetyGate


def target(cmd, frame):
    if cmd.verb in ELEMENT_REF_VERBS:
        el = cmd.args["element"]
        return dict(x=el["x"] + el["w"] // 2, y=el["y"] + el["h"] // 2, display=frame.meta.get("display", 0))
    if cmd.verb not in COORD_VERBS:
        return None
    a = cmd.args
    return dict(
        x=a.get("x", a.get("x1")),
        y=a.get("y", a.get("y1")),
        display=frame.meta.get("display", 0),
    )


CLIPBOARD_NOTICE = "I copied a picture to your clipboard. It replaced what you had copied before."


def crop_png(frame, a):
    """`copy X Y W H`: that region of `frame` as a base64 PNG with its size,
    clipped to the frame, or None when nothing of it is inside."""
    try:
        img = Image.open(BytesIO(frame.jpeg))
        box = (max(0, a["x"]), max(0, a["y"]), min(img.width, a["x"] + a["w"]), min(img.height, a["y"] + a["h"]))
        if box[2] - box[0] < 2 or box[3] - box[1] < 2:
            return None
        crop = img.crop(box).convert("RGB")
        buf = BytesIO()
        crop.save(buf, "PNG")
    except Exception:
        return None
    return dict(png=base64.b64encode(buf.getvalue()).decode("ascii"), width=crop.width, height=crop.height)


MOTION_MIN_GAP_S = 0.4  # two screenshots closer than this say little
MOTION_AFTER_ACTION_S = 0.3  # the first moments after an action show the action itself


def screen_motion(frames, last_action_t):
    """One line for the planner: did the screen change between the last two
    screenshots, with no action of ours in between? That tells a playing
    video from a paused one, and a page that is still loading from one that
    is done, which a single still picture cannot. None when there are not
    two such screenshots yet (the planner can write a wait to get them).
    Seen on a real PC: "pause the video" pressed the play/pause key again
    and again for 24 turns, never sure from one picture whether it had worked."""
    after = last_action_t + MOTION_AFTER_ACTION_S if last_action_t is not None else None
    usable = [f for f in frames if after is None or f.t >= after]
    if len(usable) < 2:
        return None
    new = usable[-1]
    old = next((f for f in reversed(usable[:-1]) if new.t - f.t >= MOTION_MIN_GAP_S), None)
    if old is None or (old.width, old.height) != (new.width, new.height):
        return None
    try:
        with Image.open(BytesIO(old.jpeg)) as a, Image.open(BytesIO(new.jpeg)) as b:
            small = (160, max(1, round(160 * new.height / new.width)))
            a, b = a.convert("L").resize(small), b.convert("L").resize(small)
            diff = ImageChops.difference(a, b).point(lambda v: 255 if v > 24 else 0)
            box = diff.getbbox()
            changed = sum(diff.histogram()[255:]) / (small[0] * small[1])
    except Exception:
        return None
    gap = f"{new.t - old.t:.1f} s apart"
    if box is None or changed < 0.002:  # a caret or a clock is not motion
        return f"Screen motion: none between the last two screenshots ({gap}): nothing is playing or still loading."
    k = new.width / small[0]
    x1, y1, x2, y2 = (round(v * k) for v in box)
    return (
        f"Screen motion: the area {x1},{y1} to {x2},{y2} changed between the last two screenshots ({gap}), with "
        "no action of yours in between: a video, an ad or an animation is playing there, or the page is still loading."
    )


def frame_before(ring, frame):
    """The frame the client sent just before `frame`, while the ring has it."""
    older = [f for f in ring.latest(64) if f.seq < frame.seq]
    return older[-1] if older else None


def stale(cmd, frame, latest, now, *, after_s=1.5, earlier=None):
    """Would this pointer line land on something else than the model saw?
    True when the frame it planned on is older than `after_s` and the spot it
    aims at looks different in the newest frame. `earlier` is the frame before
    the planned one: a spot that already differed between those two was moving
    when the model looked (a playing video, an animation), so that it differs
    again says nothing. Seen on a real PC: every click on a playing YouTube
    video was refused, three turns in a row, and a pause took 24 seconds."""
    if cmd.verb in ELEMENT_REF_VERBS:
        return False  # the client re-reads the element itself before acting
    if cmd.verb == "inspect":
        return False  # a zoom into the frame the model looked at: nothing is clicked
    if cmd.verb == "scroll":
        # A scroll presses nothing, and the page under it moves because of it.
        # Seen on a real PC: "keep scrolling" was refused after four seconds
        # as "the screen changed", by its own scrolling.
        return False
    if cmd.verb in draw.ALL_DRAW_VERBS:
        return False  # a drawing clicks nothing. Seen on a real PC: a circle over a live camera picture was refused
    point = target(cmd, frame)
    if not point or latest is frame or now - frame.t <= after_s:
        return False
    if (frame.width, frame.height, frame.meta.get("display")) != (
        latest.width,
        latest.height,
        latest.meta.get("display"),
    ):
        return True
    if frame.jpeg == latest.jpeg:
        return False
    x, y = point["x"], point["y"]
    u, v = cmd.args.get("x2", x), cmd.args.get("y2", y)
    box = (min(x, u) - 8, min(y, v) - 8, max(x, u) + 9, max(y, v) + 9)

    def pixels(f):
        with Image.open(BytesIO(f.jpeg)) as im:
            return im.crop(box).tobytes()

    spot = pixels(frame)
    if spot == pixels(latest):
        return False
    same_size = earlier is not None and (earlier.width, earlier.height) == (frame.width, frame.height)
    return not (same_size and pixels(earlier) != spot)


class WireGate(SafetyGate):
    def __init__(self, session, decider):
        self.s = session
        cfg = session.cfg
        live = session.mode != "dry-run"
        super().__init__(
            decider,
            live=live,
            confirm=self.ask,
            threshold=cfg.risk_threshold,
            timeout_s=cfg.risk_timeout_s,
            # risk_check = "off" only applies to dry runs. In background and
            # drive mode, sends, deletes, purchases, payments and credentials
            # are always risk-checked, whatever the config file says; they ask
            # first unless the user turned confirmations off in the app.
            mode=cfg.risk_check if not live else "mutating",
            confirmations=getattr(session, "confirmations", True),
            platform=getattr(session, "platform", None),
            fast_path=cfg.risk_fast_path,
        )

        self.held = session.held

    def reported_held(self) -> set[str]:
        """Keys the client says are down (client.state `held`), named as the
        gate names them (mouse_left is the mouse). A report the gate cannot
        read counts as every modifier held."""
        names = self.s.state.get("held") or []
        if not isinstance(names, list) or not all(isinstance(k, str) for k in names):
            return set(MODIFIER_KEYS)
        return {"mouse" if k.startswith("mouse") else k for k in names}

    # The gate's own held set holds only keys it approved; the client
    # reports what is really down. After a desync (a reconnect with cmd
    # still down, the set cleared on Paused or Listening) either can miss a
    # key, so a key either one holds counts: `press delete` under a reported
    # cmd asks like `press cmd+delete`.
    def held_keys(self, held=()):
        return super().held_keys(set(held) | self.reported_held())

    def mouse_held(self, held=()):
        return super().mouse_held(set(held) | self.reported_held())

    async def ask(self, cmd, verdict):
        s = self.s
        key = uuid.uuid4().hex
        await s.label("Waiting for you")
        # A floor on the target names what the line lands on: `press space
        # (button "Delete selected")`, `press #2 (button "OK" in dialog ...)`.
        target = (
            verdict.reason.removeprefix("target is ")
            if verdict.reason.startswith("target is ")
            else (verdict.reason if verdict.reason.startswith("the focused element") else "")
        )
        what = f"{cmd.raw} ({target})" if target else describe_command(cmd)
        approved = await s.request(
            key,
            "confirm.request",
            60,
            confirm_id=key,
            cmd_id=s.cmd_id,
            summary=what + (" (held: " + ", ".join(sorted(self.held)) + ")" if self.held else ""),
            countdown_s=60,
        )
        await s.label("Working")
        return approved is True

    async def finalize(self, cmd, v):
        v = self.ordered_verdict(cmd, v)
        s = self.s
        await s.emit(
            "computer.safety.finished",
            cmd_id=s.cmd_id,
            outcome="block" if v.action == "deny" else v.action,
            risk=v.risk,
            reason=v.reason,
        )
        return await super().finalize(cmd, v)


class DryRunOnly(ValueError):
    """A scripted (fake:) planner asked to act outside dry-run."""

    MESSAGE = (
        "The Demo model is scripted and runs in dry-run only. "
        "Switch to Dry-run, or pick a real model for Background or Drive."
    )

    def __init__(self, message: str = MESSAGE):
        super().__init__(message)


SCRIPTED_VENDORS = {"fake"}


def scripted(spec: str | None) -> bool:
    """True for providers that replay a fixed script instead of looking at the screen."""
    return (spec or "").partition(":")[0].strip().lower() in SCRIPTED_VENDORS


class WireSink(Executor):
    def __init__(self, session, scripted=False):
        super().__init__(DryRunBackend(), session.clock)
        self.s = session
        # Set when a scripted planner drives this sink: its lines never leave dry-run.
        self.scripted = scripted
        self.clipboard_said = False

    async def wait_title(self, cmd, want):
        """`wait title "WORDS" MS`: done as soon as the client reports a front
        window whose title has the words (it reports a few times a second and
        after every action), an error when it never does. A reply can then
        end with done and needs no second turn to look at the result."""
        s = self.s
        end = time.monotonic() + min(cmd.args["ms"] / 1000, TITLE_WAIT_CAP_S)
        while True:
            if title_has(s.state.get("front_window"), want):
                await asyncio.sleep(TITLE_SETTLE_S)  # the page under the new title paints
                return ExecResult(cmd)
            if time.monotonic() >= end:
                now = str(s.state.get("front_window") or "unknown")[:96]
                return ExecResult(cmd, error=f"title_not_seen: the front window is {now!r}")
            await asyncio.sleep(0.1)

    async def execute(self, cmd, frame):
        s = self.s
        if self.scripted and not s.scripted_ok(s.mode):
            return ExecResult(cmd, error="dry_run_only")
        if s.mode == "guide" and cmd.verb not in GUIDE_VERBS:
            # The brain refuses these first; this holds even if a caller skips it.
            return ExecResult(cmd, error="guide_mode: Guide never acts")
        if cmd.verb == "say":
            await s.emit("say", text=cmd.args["text"])
        if cmd.verb in ("task", "note"):
            await s.publish_tasks()
        if cmd.verb == "wait" and not s.local and s.platform in CLIENTS_THAT_DO_NOT_SLEEP:
            if want := cmd.args.get("title"):
                return await self.wait_title(cmd, want)
            await asyncio.sleep(min(cmd.args["ms"] / 1000, WAIT_CAP_S))
            return ExecResult(cmd)
        if cmd.verb == "wait" and cmd.args.get("title"):
            return ExecResult(cmd, error="bad_command: wait title is not available on this client; use wait MS")
        if s.local:
            res = await super().execute(cmd, frame)
            if cmd.verb == "scroll" and res.error is None:
                s.last_scroll = (s.clock.now(), cmd.args["dx"], cmd.args["dy"])
            return res
        s.validate_mode(s.mode)
        after_s = getattr(s.cfg, "stale_after_s", 1.5)
        if stale(cmd, frame, s.ring.newest(), s.clock.now(), after_s=after_s, earlier=frame_before(s.ring, frame)):
            return ExecResult(cmd, error="stale_target")
        if cmd.verb == "inspect":
            await s.emit("ink.draw", shape="rect", params=cmd.args, color="#4285ff", ttl_ms=1200)
        item = dict(
            cmd_id=s.cmd_id,
            line=cmd.raw,
            seq=frame.seq,
            frame_seq=frame.seq,
            mode=s.mode,
        )
        if point := target(cmd, frame):
            item["target"] = point
        if cmd.verb == "copy":
            # The picture is cut from the frame the model looked at, so it is
            # exactly what it asked for and nothing the client did not send.
            image = crop_png(frame, cmd.args)
            if image is None:
                return ExecResult(cmd, error="bad_command: nothing to copy in that region")
            item["image"] = image
        if cmd.verb in ELEMENT_REF_VERBS:
            if cmd.args.get("table") is None:
                return ExecResult(cmd, error="no element table")
            # The client resolves #N in this table and re-reads the element.
            item["element"] = dict(table=cmd.args["table"], n=cmd.args["el"])
        decided = s.clock.now()
        await s.label("Working")
        reply = await s.request(s.cmd_id, "computer.commands", 30, cmds=[item])
        if not reply or reply.get("ok") is not True:
            return ExecResult(cmd, error=(reply or {}).get("error") or "no acknowledgement")
        if cmd.verb in MUTATING:
            acked = s.clock.now()
            s.acted.append((acked, cmd.verb, cmd.raw))
            s.action_times.append(
                dict(
                    line=cmd.raw,
                    frame_t=frame.t,
                    decided_t=decided,
                    posted_t=client_to_session(reply.get("at"), s.ring.newest()),
                    acked_t=acked,
                )
            )
        if cmd.verb == "copy" and s.mode != "dry-run" and not self.clipboard_said:
            # The picture replaced whatever the user had copied: say so, once per task.
            self.clipboard_said = True
            await s.emit("say", text=CLIPBOARD_NOTICE)
        if cmd.verb == "scroll":  # "again" / "a little more" repeat it (instant.py)
            s.last_scroll = (s.clock.now(), cmd.args["dx"], cmd.args["dy"])
        return ExecResult(cmd, posted_t=s.clock.now())


def title_has(title, want: str) -> bool:
    """Does a window title have every word of `want` (letters and digits, any case)?"""
    have = "".join(ch if ch.isalnum() else " " for ch in str(title or "").lower()).split()
    words = "".join(ch if ch.isalnum() else " " for ch in want.lower()).split()
    return bool(words) and all(any(h.startswith(w) for h in have) for w in words)


# Client refusals the planner can work around. Nothing was posted for any of
# them, so another turn is safe. A safety denial, a failed post or anything
# unknown still stops the task, and so does every refusal in Drive mode, where
# the real pointer and keyboard are in play.
RECOVERY_HINTS = {
    "no_target_app": 'no app is receiving input yet. Write open "App name" for the app you need, or click '
    "inside one of its windows first; system-wide shortcuts such as Spotlight do not work here.",
    "open_not_found": "no app or folder has that name on this computer. Use the exact app name, or do the job "
    "in an app that is already open.",
    "off_target_app": "this session is limited to one app, so another app or a folder cannot be opened. Do the "
    "task inside the shared app, or tell the user with say what you need them to share.",
    "element_disabled": "that element is disabled right now. Look at the screenshot for what must happen first.",
    "off_target_element": "that element is not in the app you are working in. Use the elements listed this turn.",
    "no_modifier_keys": "shortcuts that hold ctrl, alt, shift or win cannot be sent in background mode on Windows. "
    "Do the same with plain keys (end, home, return, tab, arrows, pagedown), a click, or an element line "
    "(type #N, press #N, focus #N).",
}
# In Drive mode a refusal stops the task, except these: the client started
# nothing and touched neither the pointer nor the keyboard.
DRIVE_RECOVERABLE = {"open_not_found", "open_not_front", "snap_failed", "volume_failed", "title_not_seen"}
DRIVE_HINTS = {
    "open_not_found": "no app with that name is in the Start menu. Use its exact Start menu name, or press win, "
    'type the name and press return. For open "window WORDS": no open window has all of those words in its '
    "title; use one or two words from a title in open_windows (Client state).",
    # Seen on a real PC: Brave started behind the window that had the keyboard,
    # and the address typed next was sent as a chat message in that window.
    "open_not_front": "the app was started, but its window did not come to the front (it may still be starting), "
    "so the rest of that turn was not run and nothing was typed. Look at the screenshot and at front_window in "
    "Client state: if the app is in front now, go on. If not, click its window or its button on the taskbar, or "
    "write the open line again by itself. Type and press keys only when the app you mean is the front window.",
    "snap_failed": 'the front window was not placed. open "snap PLACE" moves the app window that is in front, and '
    "PLACE is left, right, top, bottom, top left, top right, bottom left, bottom right, center or maximize. Open or "
    "click the app first; a window that refuses to move can be left where it is.",
    "title_not_seen": "the front window's title did not show those words in time, so the rest of that reply "
    "(and its done) was not run. Look at the screenshot: the page may still be loading, another window may be "
    "in front, or the title may be worded differently.",
    "volume_failed": 'the volume was not set. Write open "volume N" with N from 0 to 100. If that fails again, '
    'press volumeup or volumedown (each press is 2 percent), or open "Sound settings" and use its slider.',
}

# The Rust clients (Windows, Linux) acknowledge `wait` at once without
# sleeping, so the brain does the waiting for them. Seen on a real PC: after
# "press return, wait 3000" the next screenshot still showed the old page, and
# the address was typed a second time.
CLIENTS_THAT_DO_NOT_SLEEP = {"windows", "linux"}
WAIT_CAP_S = 5.0
TITLE_WAIT_CAP_S = 10.0  # the longest `wait title` watches the front window
TITLE_SETTLE_S = 0.4  # after the title shows, before the next line or done
MAX_RECOVERIES = 2  # refusals in a row before the task stops
STATE_HINT = "Client state (untrusted): "  # the planner's line with the client's last report
KEPT_DRAWINGS_HINT = (
    "Your drawings that are on the screen now (the screenshot never shows them, and nothing here needs drawing "
    "again; erase @ID takes one of them off by the id after its @, clear takes them all off): "
)
KEPT_DRAWINGS = 40  # as many as the client keeps
FOCUS_REPORT_LAG_S = 1.2  # a client.state this long after a focus move reflects it


def _cmd_serial(cmd_id) -> int:
    """c_000000000012 -> 12; 0 for anything else (no command run yet)."""
    if isinstance(cmd_id, str) and cmd_id.startswith("c_") and cmd_id[2:].isdigit() and len(cmd_id) <= 24:
        return int(cmd_id[2:])
    return 0


def recoverable(error, mode):
    """The planner hint for a client refusal it may recover from, else None."""
    if not isinstance(error, str):
        return None
    code = error.split(":")[0].strip()
    if mode == "drive" and code in DRIVE_RECOVERABLE:
        return DRIVE_HINTS.get(code) or RECOVERY_HINTS[code]
    if mode not in ("background", "dry-run"):
        return None
    return RECOVERY_HINTS.get(code)


def client_to_session(at, frame):
    """A client-clock time on the session clock, offset by the newest frame
    (its client timestamp vs when it reached the brain; on loopback the
    upload time, a few ms, is the error). None without both."""
    client_ts = frame.meta.get("client_ts") if frame is not None else None
    if not isinstance(at, (int, float)) or not isinstance(client_ts, (int, float)):
        return None
    return at + (frame.t - client_ts)


class SessionBrain(Brain):
    _recoveries = 0
    stops_on_refused_line = False  # _dispatch below stops or recovers on each line

    def frontmost_app(self):
        """The client's last report (client.state); None in Private mode when
        another app is in front, or before the first report."""
        name = self.executor.s.state.get("frontmost_app")
        return name if isinstance(name, str) else None

    def notes_app(self):
        """The target app when the session has one (input goes only there),
        else the app the client reports in front."""
        return self.executor.s.target_app or self.frontmost_app()

    def _name_drawing(self, cmd) -> None:
        """A kept drawing with no id gets one (@d7): it is listed with it and
        `erase @d7` takes that one off. Seen on a real PC: to erase one cross
        the planner cleared the screen and drew the other marks again, and
        the last of them was over the limit."""
        s = self.executor.s
        if (
            cmd.verb not in draw.ALL_DRAW_VERBS
            or draw.base_verb(cmd.verb) in ("clear", "erase")
            or not cmd.args.get("keep")
            or cmd.args.get("id")
            or s.local
            or not self.cfg.draw
        ):
            return
        s.draw_seq += 1
        name = f"d{s.draw_seq}"
        cmd.args["id"] = name
        raw = cmd.raw.rstrip()
        cmd.raw = f"{raw[:-5]} @{name} keep" if raw.endswith(" keep") else f"{raw} @{name}"

    def turn_hints(self):
        """The client's state as it is now, not as it was when the task
        started. Seen on a real PC: the prompt kept saying the front window
        was Settings for a whole task, so the planner opened Brave, which was
        already in front, three more times."""
        s = self.executor.s
        fresh = s.state_hint()
        hints = [h for h in self.hints if not h.startswith(STATE_HINT)]
        if fresh:
            hints.append(fresh)
        if s.mode == "drive" and (moving := screen_motion(s.ring.latest(4), self._last_dispatch_t)):
            hints.append(moving)
        if s.mode == "drive" and not s.local and s.platform == "windows":
            # The expert's way for the app in front and the app the task names.
            if guide := windows_apps.hint_for(s.state.get("front_window"), self.task):
                hints.append(guide)
        if s.kept_drawings:
            # The overlay is never in the screenshots. Seen on a real PC: asked
            # for an X in a square of the grid it had just drawn, the planner
            # could not see the grid, drew it again, and ran into the limit.
            hints.append(KEPT_DRAWINGS_HINT + "; ".join(s.kept_drawings))
        return hints

    async def _fresh_focus(self):
        """Wait (bounded) for a focus report that counts now, from a client
        that sends them; at once None from one that never has."""
        s = self.executor.s
        if not getattr(s, "reports_focus", False):
            return None
        deadline = time.monotonic() + FOCUS_WAIT_S
        while True:
            if (focused := self.client_focus()) is not None:
                return focused
            if time.monotonic() >= deadline or self.killswitch.stopped:
                return None
            await asyncio.sleep(0.05)

    def _note_focus_moved(self):
        # Kept on the session, not this brain: each task (and each Insert)
        # gets a new brain, and the client's report may predate any of them.
        super()._note_focus_moved()
        s = self.executor.s
        s.focus_moved_t = self._focus_moved_t
        s.focus_moved_serial = s.serial

    def client_focus(self):
        """The focused element of the target app (the frontmost app without
        one) from the client's last client.state `ax_focus`: {role, title,
        context?}, where context is the title and text of the dialog around
        it. Untrusted app text, read only by the safety gate.

        None when the report may predate the last line that moved focus.
        `after_cmd` names the last command the client had run when it started
        reading focus; a focus-moving line with a later id makes the report
        stale however recently it arrived (a slow read reports old focus).
        A report without `after_cmd` counts only before any line moved focus.
        Also, a report counts only once it arrived FOCUS_REPORT_LAG_S after
        that line ran."""
        s = self.executor.s
        if getattr(s, "state_t", 0.0) < getattr(s, "focus_moved_t", 0.0) + FOCUS_REPORT_LAG_S:
            return None
        f = s.state.get("ax_focus")
        if not isinstance(f, dict):
            return None
        after = _cmd_serial(f.get("after_cmd"))
        if after < getattr(s, "focus_moved_serial", 0) or after > s.serial:
            # Older than the last focus move, or naming a command this
            # session never sent (c_999999999999): not a report to trust.
            return None
        role, title, context = (_clean_text(f.get(k)) for k in ("role", "title", "context"))
        if not role:
            return None
        el = {"role": role[:64]}
        if title:
            el["title"] = title
        if context:
            el["dialog"] = context
        return el

    async def _dispatch(self, cmd, timing, frame, assessment=None):
        if cmd.verb == "point" or self.refuses(cmd):
            # Not sent to the client: the pointer lane returns lines, and each
            # one comes back through this method (cmd id, gate, client ack).
            # Guide mode refuses acting lines before they get a command id.
            return await Brain._dispatch(self, cmd, timing, frame, assessment)
        s = self.executor.s
        if (self.interrupted.is_set() or self.killswitch.stopped) and not self._releasing:
            self._not_run(cmd)
            if assessment:
                assessment.cancel()
            return
        self._name_drawing(cmd)
        if self.refuses_draw(cmd, timing, assessment):
            return  # over a limit or not drawable on this client: no command id, the run goes on
        if not s.local:
            self.executor.held.keys = list(s.state.get("held", []))
        s.serial += 1
        s.cmd_id = f"c_{s.serial:012d}"
        await s.emit("computer.safety.started", cmd_id=s.cmd_id)
        await super()._dispatch(cmd, timing, frame, assessment)
        timing.extra["cmd_id"] = s.cmd_id
        await self.report(timing)
        error = timing.extra.get("error")
        if error and cmd.verb in draw.ALL_DRAW_VERBS:
            # A drawing the client could not show (over a password field, too
            # many on screen, drawing paused): the model gets the feedback
            # line, nothing was acted on, the run goes on. A `done` in the
            # same reply does not count, though: it is not on the screen.
            self._turn_failed = True
            if error.startswith("draw_limit"):
                self.feedback.append(
                    "draw_limit: too many drawings are on the screen. Write clear first, then draw what is "
                    "needed again with fewer lines (one stroke can be a whole shape)."
                )
            return
        if not error and cmd.verb in draw.ALL_DRAW_VERBS and not s.local:
            s.drawn(cmd)
        if error or timing.extra.get("verdict") == "deny":
            self._done_summary = None
            self.interrupt("command rejected")
            if error == "stale_target":
                if not await s.ring.wait_for(lambda f: f.seq > frame.seq, 5):
                    self.killswitch.trigger("no fresh frame")
            elif (hint := recoverable(error, s.mode)) and self._recoveries < MAX_RECOVERIES:
                # The client refused the line and posted nothing: tell the
                # planner why and let it try another way on the next turn.
                self._recoveries += 1
                self.feedback.append(f"{cmd.raw} did not run ({error.split(':')[0]}): {hint}")
            else:
                self.killswitch.trigger("command failed or denied")
        elif cmd.verb in MUTATING:
            self._recoveries = 0

    async def report(self, timing):
        c = timing.clocks()
        await self.executor.s.emit(
            "clock.report",
            cmd_id=timing.extra["cmd_id"],
            obs=c["observation"],
            net=c["transport"],
            inf=c["inference"],
            line=c["line"],
            disp=c["dispatch"],
            app=c["app_response"],
            fb=c["feedback"],
        )

    async def report_updates(self):
        """Re-send clocks that gained app response or feedback since."""
        for t in self.timings:
            if t.app_response_t is not None and t.extra.get("reported") != (
                t.app_response_t,
                t.feedback_t,
            ):
                await self.report(t)
                t.extra["reported"] = (t.app_response_t, t.feedback_t)

    async def _turn(self, turn):
        result = await super()._turn(turn)
        await self.report_updates()
        return result

    async def run(self, task):
        result = await super().run(task)
        await self.report_updates()
        return result

    async def raw(self, lines):
        frame = self.ring.newest()
        if not frame or not lines:
            raise ValueError("need a frame and at least one command")
        table = self.elements.for_frame(frame.width, frame.height) if self.elements else None
        commands = [parse_line(line, width=frame.width, height=frame.height, elements=table) for line in lines]
        if any(not isinstance(c, Command) or "\n" in line or "\r" in line for c, line in zip(commands, lines)):
            raise ValueError("invalid command batch")
        self.task = "Direct commands"
        try:
            for i, cmd in enumerate(commands, 1):
                t = self.clock.now()
                await self._dispatch(cmd, ActionTiming(1, i, cmd.raw, frame.t, t, t, t, t), frame)
                last = self.timings[-1].extra
                if self.interrupted.is_set() or last["verdict"] == "deny" and not last.get("soft"):
                    break
        finally:
            # MCP act, Live act and Insert end here, and the caller then goes
            # back to Listening: never leave the mouse button down.
            await self._let_go_bounded("direct commands ended")
        return self.confirmed

    async def _release_after_stalled_move(self):
        """The move back stalled: send `release mouse` without waiting for
        its acknowledgement. The client runs lines in order, so the button
        goes up after the move, where it went down."""
        s = self.executor.s
        frame = self.ring.newest()
        if s.local or frame is None:
            return
        s.serial += 1
        s.cmd_id = f"c_{s.serial:012d}"
        item = dict(cmd_id=s.cmd_id, line="release mouse", seq=frame.seq, frame_seq=frame.seq, mode=s.mode)
        await s.emit("computer.commands", cmds=[item])
