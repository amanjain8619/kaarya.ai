//! Drawing on the user's screen (`x-draw` in the protocol), OS-neutral.
//!
//! The brain sends drawing lines in their canonical form (draw.format_line):
//! `verb [K] (#N | numbers) ["text"] [@id] [color=..] [icon=..] [width=..]
//! [speed=..] [straight] [keep]`, coordinates in frame pixels. This module
//! parses them, turns each into a few primitives in global screen pixels
//! ([`Prim`]) and keeps them in a [`Scene`] with the protocol's limits and
//! fading. A client's overlay window only paints `Scene::prims`.
//!
//! The scene also holds what the client itself shows: the status pill
//! (listening, thinking, working, waiting for a tap) and a ring where the
//! agent just acted.
//!
//! Not done here (the macOS app does them): ink drawn at a pace (it appears
//! at once), icons, drawings that follow a moving window, `draw.event`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// At most this many drawings on screen; the oldest one not kept goes first.
pub const MAX_DRAWINGS: usize = 64;
/// At most this many kept drawings (`draw_limit` beyond).
pub const MAX_KEPT: usize = 40;
/// A drawing without `keep` fades after this long.
pub const FADE: Duration = Duration::from_secs(6);
/// The written answer card stays longer: it is read.
pub const ANSWER_FADE: Duration = Duration::from_secs(45);
/// The pointer and its label.
pub const POINTER_FADE: Duration = Duration::from_secs(12);
/// What the agent says, written at the bottom of the screen.
pub const CAPTION_FADE: Duration = Duration::from_secs(8);
/// At most this much of it (the newest part).
const CAPTION_CHARS: usize = 240;
/// The ring where the agent acted.
pub const RING_FADE: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// The overlay window's transparent colour: never drawn with.
pub const KEY: Rgb = Rgb(255, 0, 254);
pub const ACCENT: Rgb = Rgb(0, 145, 255);
pub const WHITE: Rgb = Rgb(255, 255, 255);
pub const INK: Rgb = Rgb(24, 26, 32);
const MARKER: Rgb = Rgb(255, 214, 10);

/// What an overlay window paints, in global screen pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum Prim {
    /// An open path.
    Line {
        pts: Vec<(f64, f64)>,
        color: Rgb,
        width: f64,
    },
    /// Outlines of `[x, y, w, h]`.
    Ellipse {
        rect: [f64; 4],
        color: Rgb,
        width: f64,
    },
    Rect {
        rect: [f64; 4],
        color: Rgb,
        width: f64,
    },
    /// A filled circle.
    Disc {
        x: f64,
        y: f64,
        r: f64,
        color: Rgb,
    },
    /// Text on a filled, rounded background, wrapped at `max_w`. Its top-left
    /// corner is at (x, y); `center`: (x, y) is its centre instead.
    Note {
        x: f64,
        y: f64,
        text: String,
        size: u32,
        fg: Rgb,
        bg: Rgb,
        max_w: f64,
        center: bool,
    },
}

/// What the client is doing, shown as a pill at the top of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Idle,
    Listening,
    Thinking,
    Working,
    /// The brain asks before an action: the user taps the talk keys to allow it.
    Confirm,
    /// Live mode: always listening.
    Live,
    /// Live mode: the agent is talking.
    Speaking,
}

/// One parsed drawing line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DrawLine {
    pub verb: String,
    /// `step K`.
    pub k: Option<u32>,
    pub nums: Vec<i64>,
    /// `#N`: an element of the command's table.
    pub element: Option<u32>,
    pub text: Option<String>,
    pub id: Option<String>,
    pub color: Option<Rgb>,
    pub width: Option<u32>,
    /// `size=N` on a label: the height of its text in pixels.
    pub size: Option<u32>,
    pub keep: bool,
    pub straight: bool,
}

const VERBS: [&str; 17] = [
    "point",
    "box",
    "highlight",
    "circle",
    "ellipse",
    "line",
    "arrow",
    "stroke",
    "step",
    "label",
    "card",
    "text",
    "pen",
    "marker",
    "erase",
    "clear",
    "answer",
];

fn color(name: &str) -> Option<Rgb> {
    let rgb = match name {
        "red" => Rgb(255, 59, 48),
        "orange" => Rgb(255, 149, 0),
        "yellow" => Rgb(255, 204, 0),
        "green" => Rgb(52, 199, 89),
        "mint" => Rgb(0, 199, 190),
        "teal" => Rgb(48, 176, 199),
        "cyan" => Rgb(50, 173, 230),
        "blue" => Rgb(0, 122, 255),
        "indigo" => Rgb(88, 86, 214),
        "purple" => Rgb(175, 82, 222),
        "pink" => Rgb(255, 45, 85),
        "brown" => Rgb(162, 132, 94),
        "gray" => Rgb(142, 142, 147),
        "white" => WHITE,
        "black" => Rgb(1, 1, 1),
        hex => {
            let h = hex.strip_prefix('#')?;
            if !(h.len() == 6 || h.len() == 8) || !h.is_ascii() {
                return None;
            }
            let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
            Rgb(b(0)?, b(2)?, b(4)?)
        }
    };
    // The transparent colour would draw a hole.
    Some(if rgb == KEY { Rgb(255, 0, 255) } else { rgb })
}

/// Split on spaces and commas outside double quotes; a quoted token keeps its quotes.
fn tokens(rest: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() || c == ',' {
            chars.next();
            continue;
        }
        let mut tok = String::new();
        if c == '"' {
            tok.push(chars.next().unwrap());
            let mut closed = false;
            while let Some(c) = chars.next() {
                tok.push(c);
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        tok.push(n);
                    }
                } else if c == '"' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err("unterminated quoted string".into());
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == ',' {
                    break;
                }
                tok.push(chars.next().unwrap());
            }
        }
        out.push(tok);
    }
    Ok(out)
}

fn unquote(tok: &str) -> String {
    let inner = &tok[1..tok.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// A drawing line, or None when `line` is not one (another verb, or the
/// pointer lane's `point "Click the button"`). Err: a drawing line this
/// client cannot read.
pub fn parse(line: &str) -> Option<Result<DrawLine, String>> {
    let line = line.trim();
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    if !VERBS.contains(&verb) {
        return None;
    }
    let toks = match tokens(rest) {
        Ok(t) => t,
        Err(e) => return Some(Err(e)),
    };
    if verb == "point"
        && !toks
            .first()
            .is_some_and(|t| t.starts_with('#') || t.parse::<f64>().is_ok())
    {
        return None;
    }
    Some(read(verb, toks))
}

fn read(verb: &str, toks: Vec<String>) -> Result<DrawLine, String> {
    let mut d = DrawLine {
        verb: verb.into(),
        ..Default::default()
    };
    let mut toks = toks.into_iter().peekable();
    if verb == "step" {
        let k = toks.next().and_then(|t| t.parse::<u32>().ok()).ok_or("step needs K")?;
        d.k = Some(k);
    }
    while let Some(t) = toks.peek() {
        if let Some(n) = t.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
            d.element = Some(n);
        } else if let Ok(v) = t.parse::<f64>() {
            d.nums.push(v.round() as i64);
        } else {
            break;
        }
        toks.next();
    }
    for t in toks {
        if t.starts_with('"') {
            d.text = Some(unquote(&t));
        } else if let Some(id) = t.strip_prefix('@') {
            d.id = Some(id.to_string());
        } else if t == "keep" {
            d.keep = true;
        } else if t == "straight" {
            d.straight = true;
        } else if let Some(c) = t.strip_prefix("color=") {
            d.color = Some(color(&c.to_lowercase()).ok_or(format!("unknown color {c}"))?);
        } else if let Some(w) = t.strip_prefix("width=") {
            d.width = Some(w.parse::<u32>().map_err(|_| "bad width")?.clamp(1, 24));
        } else if let Some(z) = t.strip_prefix("size=") {
            d.size = Some(z.parse::<u32>().map_err(|_| "bad size")?.clamp(10, 200));
        } else if t.starts_with("icon=") || t.starts_with("speed=") {
            // No icons here, and ink appears at once.
        } else if let Some(c) = color(&t.to_lowercase()) {
            d.color = Some(c);
        } else {
            return Err(format!("unknown {verb} option {t}"));
        }
    }
    let n = d.nums.len();
    let placed = |want: usize| d.element.is_some() || n == want;
    let ok = match verb {
        "clear" => n == 0 && d.element.is_none(),
        "point" | "label" | "card" | "text" | "step" => placed(2),
        "box" | "highlight" | "ellipse" => placed(4),
        "circle" => placed(3),
        "line" => n == 4,
        "arrow" => placed(4),
        "stroke" => n >= 4 && n % 2 == 0,
        "pen" | "marker" => n >= 4 && n % 2 == 0,
        "erase" => d.id.is_some() || n == 4,
        "answer" => d.element.is_some() || n == 0 || n == 2,
        _ => false,
    };
    if !ok {
        return Err(format!("{verb}: wrong number of coordinates"));
    }
    if matches!(verb, "label" | "card" | "text" | "answer") && d.text.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return Err(format!("{verb} needs text"));
    }
    Ok(d)
}

/// How one frame's pixels map to global screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Map {
    pub region: [f64; 4],
    pub frame: [u32; 2],
}

impl Map {
    fn sx(&self) -> f64 {
        self.region[2] / self.frame[0].max(1) as f64
    }
    fn sy(&self) -> f64 {
        self.region[3] / self.frame[1].max(1) as f64
    }
    fn pt(&self, x: i64, y: i64) -> (f64, f64) {
        (
            self.region[0] + (x as f64 + 0.5) * self.sx(),
            self.region[1] + (y as f64 + 0.5) * self.sy(),
        )
    }
    fn rect(&self, r: [i64; 4]) -> [f64; 4] {
        [
            self.region[0] + r[0] as f64 * self.sx(),
            self.region[1] + r[1] as f64 * self.sy(),
            r[2] as f64 * self.sx(),
            r[3] as f64 * self.sy(),
        ]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub id: Option<String>,
    pub keep: bool,
    pub born: Instant,
    pub ttl: Duration,
    /// Where it is, for `erase X Y W H`.
    pub anchor: (f64, f64),
    pub prims: Vec<Prim>,
}

/// Everything on the overlay. Shared between the session (which changes it)
/// and the overlay window's thread (which expires and paints it).
#[derive(Debug, Default)]
pub struct Scene {
    pub drawings: Vec<Drawing>,
    pointer: Option<((f64, f64), String, Instant)>,
    ring: Option<((f64, f64), Instant)>,
    caption: Option<(String, Instant)>,
    status: Status,
    /// What the agent is doing right now, shown in the pill while it works.
    step: Option<String>,
    /// `[x, y, w, h]` of the screen the pill sits on (set by the window).
    pub screen: [f64; 4],
    /// Bumped on every change: the window repaints when it differs.
    pub version: u64,
}

pub type SharedScene = Arc<Mutex<Scene>>;

/// The longest step text the pill shows.
pub const STEP_CHARS: usize = 44;

/// A command line in plain words for the pill: `type "google.com"` is
/// "Typing google.com", `open "snap top right"` is "Placing the window top
/// right". None for a drawing line or one that needs no words.
pub fn step_text(line: &str) -> Option<String> {
    let line = line.trim();
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    let quoted = rest.split('"').nth(1).unwrap_or("").trim();
    let short = |s: &str| {
        let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if s.chars().count() > 28 {
            format!("{}...", s.chars().take(28).collect::<String>())
        } else {
            s
        }
    };
    Some(match verb {
        "double" | "doubleclick" | "double_click" | "dblclick" => "Double-clicking".to_string(),
        "rightclick" | "right_click" => "Right-clicking".to_string(),
        "click" if rest.split_whitespace().any(|w| w == "right") => "Right-clicking".to_string(),
        "click" | "ax_press" | "el_press" => "Clicking".to_string(),
        "move" | "hover" => "Moving the pointer".to_string(),
        "drag" | "mouse_down" | "mouse_up" => "Dragging".to_string(),
        "scroll" => "Scrolling".to_string(),
        "type" | "el_type" if !quoted.is_empty() => format!("Typing {}", short(quoted)),
        "type" | "el_type" => "Typing".to_string(),
        "press" | "hold" | "release" if !rest.is_empty() => format!("Pressing {}", short(rest)),
        "open" => match quoted.strip_prefix("snap ").or(quoted.strip_prefix("Snap ")) {
            Some(place) => format!("Placing the window {}", short(place)),
            None if quoted.is_empty() => "Opening an app".to_string(),
            None => format!("Opening {}", short(quoted)),
        },
        _ => return None,
    })
}

fn label_note(x: f64, y: f64, text: &str, color: Rgb) -> Prim {
    Prim::Note {
        x,
        y,
        text: text.into(),
        size: 15,
        fg: WHITE,
        bg: color,
        max_w: 360.0,
        center: false,
    }
}

/// A curved (or straight) arrow shaft and its head.
fn arrow(a: (f64, f64), b: (f64, f64), straight: bool, color: Rgb, width: f64) -> Vec<Prim> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let bend = if straight { 0.0 } else { 0.14 * len };
    // Control point: the middle, pushed sideways.
    let c = ((a.0 + b.0) / 2.0 - dy / len * bend, (a.1 + b.1) / 2.0 + dx / len * bend);
    let pts: Vec<(f64, f64)> = (0..=16)
        .map(|i| {
            let t = i as f64 / 16.0;
            let u = 1.0 - t;
            (
                u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
                u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
            )
        })
        .collect();
    // The head follows the shaft's end direction.
    let (tx, ty) = (b.0 - c.0, b.1 - c.1);
    let tl = (tx * tx + ty * ty).sqrt().max(1.0);
    let (ux, uy) = (tx / tl, ty / tl);
    let head = (10.0 + 2.0 * width).min(len * 0.5);
    let wing = |s: f64| {
        (
            b.0 - ux * head - uy * head * 0.5 * s,
            b.1 - uy * head + ux * head * 0.5 * s,
        )
    };
    vec![
        Prim::Line { pts, color, width },
        Prim::Line {
            pts: vec![wing(1.0), b, wing(-1.0)],
            color,
            width,
        },
    ]
}

/// Card and answer text without the markdown marks a plain card cannot show.
pub fn plain(text: &str) -> String {
    text.lines()
        .map(|l| {
            l.trim_start_matches('#')
                .trim_start()
                .replace("**", "")
                .replace('`', "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Scene {
    fn touch(&mut self) {
        self.version += 1;
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn set_status(&mut self, status: Status) {
        if self.status != status {
            self.status = status;
            if status != Status::Working {
                self.step = None; // the next job starts with a clean pill
            }
            self.touch();
        }
    }

    /// What the agent is doing right now ("Typing google.com", "Looking at
    /// the screen"), for the pill while it works. Between two steps the
    /// model thinks for a second or two: the pill says so instead of
    /// standing still.
    pub fn set_step(&mut self, step: Option<&str>) {
        let step = step.map(|s| s.chars().take(STEP_CHARS).collect::<String>());
        if self.step != step {
            self.step = step;
            self.touch();
        }
    }

    /// What the agent says, as a caption at the bottom of the screen (the
    /// newest part of a long reply). It fades [`CAPTION_FADE`] after the
    /// last update; an empty text removes it.
    pub fn set_caption(&mut self, text: &str, now: Instant) {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let chars = text.chars().count();
        let shown = if chars > CAPTION_CHARS {
            // The newest part, from a word start.
            let tail: String = text.chars().skip(chars - CAPTION_CHARS).collect();
            format!("...{}", tail.split_once(' ').map_or(tail.as_str(), |(_, rest)| rest))
        } else {
            text
        };
        let new = (!shown.is_empty()).then_some(shown);
        if self.caption.as_ref().map(|c| &c.0) != new.as_ref() {
            self.touch();
        }
        self.caption = new.map(|t| (t, now));
    }

    /// The agent clicked (or would click) at a global point.
    pub fn acted_at(&mut self, x: f64, y: f64, now: Instant) {
        self.ring = Some(((x, y), now));
        self.touch();
    }

    /// Apply one drawing line. `map`: the frame the line's coordinates are in;
    /// `element`: the frame rect of `#N` when the line names one. Err is the
    /// client error for the command result (`bad_command: ...`, `draw_limit`).
    pub fn apply(&mut self, d: &DrawLine, map: Map, element: Option<[i64; 4]>, now: Instant) -> Result<(), String> {
        if d.element.is_some() && element.is_none() {
            return Err("stale_target".into());
        }
        let color = d.color.unwrap_or(if d.verb == "marker" { MARKER } else { ACCENT });
        let width = d.width.map_or(if d.verb == "marker" { 14.0 } else { 3.0 }, f64::from);
        let n = &d.nums;
        let label = d.text.as_deref().filter(|t| !t.trim().is_empty());
        // The element's rect and centre, or the line's own numbers.
        let el = element.map(|r| map.rect(r));
        let el_centre = el.map(|r| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0));
        let at = |i: usize| map.pt(n[i], n[i + 1]);
        let mut prims = Vec::new();
        let mut ttl = FADE;
        let anchor;
        match d.verb.as_str() {
            "clear" => {
                self.drawings.clear();
                self.pointer = None;
                self.touch();
                return Ok(());
            }
            "erase" => {
                let before = self.drawings.len();
                if let Some(id) = &d.id {
                    self.drawings.retain(|g| g.id.as_ref() != Some(id));
                } else {
                    let r = map.rect([n[0], n[1], n[2], n[3]]);
                    self.drawings.retain(|g| {
                        let (x, y) = g.anchor;
                        !(x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3])
                    });
                }
                if self.drawings.len() != before {
                    self.touch();
                }
                return Ok(());
            }
            "point" => {
                let p = el_centre.unwrap_or_else(|| at(0));
                self.pointer = Some((p, label.unwrap_or_default().to_string(), now));
                self.touch();
                return Ok(());
            }
            "box" | "highlight" | "ellipse" | "circle" => {
                let rect = match (el, d.verb.as_str()) {
                    // Around the element, with a little air.
                    (Some(r), _) => [r[0] - 4.0, r[1] - 4.0, r[2] + 8.0, r[3] + 8.0],
                    (None, "circle") => {
                        let (cx, cy) = at(0);
                        let r = n[2] as f64 * (map.sx() + map.sy()) / 2.0;
                        [cx - r, cy - r, 2.0 * r, 2.0 * r]
                    }
                    (None, _) => map.rect([n[0], n[1], n[2], n[3]]),
                };
                anchor = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
                prims.push(if matches!(d.verb.as_str(), "box" | "highlight") {
                    Prim::Rect { rect, color, width }
                } else {
                    Prim::Ellipse { rect, color, width }
                });
                if let Some(t) = label {
                    prims.push(label_note(rect[0], rect[1] - 30.0, t, color));
                }
            }
            "line" => {
                anchor = at(0);
                prims.push(Prim::Line {
                    pts: vec![at(0), at(2)],
                    color,
                    width,
                });
            }
            "arrow" => {
                let (a, b) = match el_centre {
                    // From up and to the left, to the element.
                    Some(c) => ((c.0 - 110.0, c.1 - 90.0), c),
                    None => (at(0), at(2)),
                };
                anchor = b;
                prims.extend(arrow(a, b, d.straight, color, width));
                if let Some(t) = label {
                    prims.push(label_note(a.0 - 12.0, a.1 - 34.0, t, color));
                }
            }
            "stroke" => {
                let pts: Vec<(f64, f64)> = n.chunks(2).map(|p| map.pt(p[0], p[1])).collect();
                anchor = pts[0];
                prims.push(Prim::Line { pts, color, width });
            }
            "pen" | "marker" => {
                let (mut x, mut y) = (n[0], n[1]);
                let mut pts = vec![map.pt(x, y)];
                for m in n[2..].chunks(2) {
                    x += m[0];
                    y += m[1];
                    pts.push(map.pt(x, y));
                }
                anchor = pts[0];
                prims.push(Prim::Line { pts, color, width });
            }
            "step" => {
                let (x, y) = el.map(|r| (r[0], r[1])).unwrap_or_else(|| at(0));
                anchor = (x, y);
                prims.push(Prim::Disc { x, y, r: 15.0, color });
                prims.push(Prim::Note {
                    x,
                    y,
                    text: d.k.unwrap_or(1).to_string(),
                    size: 17,
                    fg: WHITE,
                    bg: color,
                    max_w: 40.0,
                    center: true,
                });
                if let Some(t) = label {
                    prims.push(label_note(x + 22.0, y - 13.0, t, color));
                }
            }
            "label" | "text" => {
                let (x, y) = el.map(|r| (r[0], r[1] + r[3] + 6.0)).unwrap_or_else(|| at(0));
                anchor = (x, y);
                let mut note = label_note(x + 10.0, y - 12.0, label.unwrap_or_default(), color);
                if let (Some(z), Prim::Note { size, max_w, .. }) = (d.size, &mut note) {
                    // Big writing: the text as tall as asked, on one line when it fits the screen.
                    *size = z;
                    *max_w = (z as f64 * 14.0).max(360.0);
                }
                prims.push(note);
            }
            "card" | "answer" => {
                let answer = d.verb == "answer";
                let max_w = if answer { 460.0 } else { 320.0 };
                let (x, y) = match (el, n.len()) {
                    (Some(r), _) => (r[0] + r[2] + 12.0, r[1]),
                    (None, 2) => at(0),
                    // The answer card's own place: the top-right corner of the frame.
                    _ => (map.region[0] + map.region[2] - max_w - 40.0, map.region[1] + 90.0),
                };
                anchor = (x, y);
                if answer {
                    ttl = ANSWER_FADE;
                    // One answer card at a time.
                    self.drawings.retain(|g| g.id.as_deref() != Some("answer"));
                }
                prims.push(Prim::Note {
                    x,
                    y,
                    text: plain(label.unwrap_or_default()),
                    size: if answer { 17 } else { 15 },
                    fg: WHITE,
                    bg: INK,
                    max_w,
                    center: false,
                });
            }
            other => return Err(format!("bad_command: unknown drawing {other}")),
        }
        let id =
            d.id.clone()
                .or_else(|| (d.verb == "answer").then(|| "answer".to_string()));
        // The same @id draws it again in a new place.
        if let Some(id) = &d.id {
            self.drawings.retain(|g| g.id.as_ref() != Some(id));
        }
        if d.keep && self.drawings.iter().filter(|g| g.keep).count() >= MAX_KEPT {
            return Err("draw_limit".into());
        }
        while self.drawings.len() >= MAX_DRAWINGS {
            match self.drawings.iter().position(|g| !g.keep) {
                Some(i) => {
                    self.drawings.remove(i);
                }
                None => return Err("draw_limit".into()),
            }
        }
        self.drawings.push(Drawing {
            id,
            keep: d.keep,
            born: now,
            ttl,
            anchor,
            prims,
        });
        self.touch();
        Ok(())
    }

    /// Drop what has faded. Returns whether anything changed.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self
            .caption
            .as_ref()
            .is_some_and(|c| now.saturating_duration_since(c.1) >= CAPTION_FADE)
        {
            self.caption = None;
            self.touch();
        }
        let before = (self.drawings.len(), self.pointer.is_some(), self.ring.is_some());
        self.drawings
            .retain(|g| g.keep || now.saturating_duration_since(g.born) < g.ttl);
        if self
            .pointer
            .as_ref()
            .is_some_and(|p| now.saturating_duration_since(p.2) >= POINTER_FADE)
        {
            self.pointer = None;
        }
        if self
            .ring
            .is_some_and(|r| now.saturating_duration_since(r.1) >= RING_FADE)
        {
            self.ring = None;
        }
        let changed = before != (self.drawings.len(), self.pointer.is_some(), self.ring.is_some());
        if changed {
            self.touch();
        }
        changed
    }

    /// Everything to paint now, back to front.
    pub fn prims(&self) -> Vec<Prim> {
        let mut out: Vec<Prim> = self.drawings.iter().flat_map(|g| g.prims.iter().cloned()).collect();
        if let Some(((x, y), _)) = self.ring {
            out.push(Prim::Ellipse {
                rect: [x - 18.0, y - 18.0, 36.0, 36.0],
                color: ACCENT,
                width: 4.0,
            });
        }
        if let Some(((x, y), label, _)) = &self.pointer {
            out.push(Prim::Disc {
                x: *x,
                y: *y,
                r: 9.0,
                color: ACCENT,
            });
            out.push(Prim::Ellipse {
                rect: [x - 16.0, y - 16.0, 32.0, 32.0],
                color: ACCENT,
                width: 3.0,
            });
            if !label.is_empty() {
                out.push(label_note(x + 22.0, y + 8.0, label, ACCENT));
            }
        }
        if let Some((text, _)) = &self.caption {
            out.push(Prim::Note {
                x: self.screen[0] + self.screen[2] / 2.0,
                y: self.screen[1] + self.screen[3] - 130.0,
                text: text.clone(),
                size: 20,
                fg: WHITE,
                bg: INK,
                max_w: 900.0,
                center: true,
            });
        }
        let working = match &self.step {
            Some(step) => format!("{step}  (Esc twice stops)"),
            None => "Working...  Esc twice stops".to_string(),
        };
        let pill = match self.status {
            Status::Idle => None,
            Status::Listening => Some(("Listening...  release to send", Rgb(255, 59, 48))),
            Status::Thinking => Some(("Thinking...", Rgb(88, 86, 214))),
            Status::Working => Some((working.as_str(), ACCENT)),
            Status::Confirm => Some(("Allow this step?  Tap Ctrl+Space", Rgb(255, 149, 0))),
            Status::Live => Some(("Live: just talk.  Esc twice stops", Rgb(52, 199, 89))),
            Status::Speaking => Some(("Speaking...  Ctrl+Space to cut in", Rgb(88, 86, 214))),
        };
        if let Some((text, bg)) = pill {
            out.push(Prim::Note {
                x: self.screen[0] + self.screen[2] / 2.0,
                y: self.screen[1] + 34.0,
                text: text.into(),
                size: 17,
                fg: WHITE,
                bg,
                max_w: 520.0,
                center: true,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: Map = Map {
        region: [0.0, 0.0, 1920.0, 1080.0],
        frame: [1280, 720],
    };

    fn line(s: &str) -> DrawLine {
        parse(s).unwrap_or_else(|| panic!("not a drawing: {s}")).unwrap()
    }

    fn drawn(s: &str) -> Scene {
        let mut scene = Scene::default();
        scene.apply(&line(s), MAP, None, Instant::now()).unwrap();
        scene
    }

    #[test]
    fn every_canonical_line_the_brain_writes_parses() {
        for s in [
            "box 10 20 300 40 \"Search box\" @a color=red width=4 keep",
            "highlight 10 20 300 40",
            "circle 640 360 40",
            "circle 640 360 40 \"Here\"",
            "ellipse 10 20 300 40 color=#00ff00",
            "line 1 2 300 400 width=2",
            "arrow 1 2 300 400 \"Click here\" straight",
            "stroke 1 2 30 40 50 60 speed=700",
            "step 3 100 200 \"Then this\" icon=star.fill",
            "label 100 200 \"File menu\"",
            "card 100 200 \"Two lines\\nof text\"",
            "text 100 200 \"plain\"",
            "pen 100 100 10 0 0 10 -10 0",
            "marker 100 100 60 0 color=yellow",
            "erase @a",
            "erase 0 0 100 100",
            "clear",
            "answer \"## How\\n1. Open **File**\\n2. Click `Save`\"",
            "answer 300 200 \"Here\"",
            "point 640 360 \"Start\"",
            "point 640 360",
            "box #7 \"Name\"",
            "point #3 \"OK\"",
            "step 2 #7",
        ] {
            let d = line(s);
            assert_eq!(d.verb, s.split(' ').next().unwrap(), "{s}");
        }
        let d = line("box 10 20 300 40 \"Search \\\"box\\\"\" @a color=red width=4 keep");
        assert_eq!(d.nums, [10, 20, 300, 40]);
        assert_eq!(d.text.as_deref(), Some("Search \"box\""));
        assert_eq!(
            (d.id.as_deref(), d.color, d.width, d.keep),
            (Some("a"), color("red"), Some(4), true)
        );
        assert_eq!(line("step 3 #7 \"x\"").k, Some(3));
        assert_eq!(line("step 3 #7 \"x\"").element, Some(7));
    }

    #[test]
    fn other_lines_are_not_drawings_and_bad_ones_are_refused() {
        for s in [
            "click 10 20",
            "type \"box 1 2 3 4\"",
            "press return",
            "point \"Click the Apply button\"",
            "done \"ok\"",
        ] {
            assert!(parse(s).is_none(), "{s}");
        }
        for s in [
            "box 1 2 3",
            "circle 1 2",
            "label 1 2",
            "card 1 2 \" \"",
            "box 1 2 3 4 shiny",
            "label 1 2 \"open",
            "stroke 1 2 3",
        ] {
            assert!(parse(s).unwrap().is_err(), "{s}");
        }
    }

    #[test]
    fn frame_pixels_become_screen_pixels() {
        // A 1280x720 frame of a 1920x1080 screen: everything grows by 1.5.
        let scene = drawn("box 100 200 300 40 \"Search\"");
        assert_eq!(
            scene.drawings[0].prims[0],
            Prim::Rect {
                rect: [150.0, 300.0, 450.0, 60.0],
                color: ACCENT,
                width: 3.0
            }
        );
        assert!(matches!(&scene.drawings[0].prims[1], Prim::Note { text, .. } if text == "Search"));
        let scene = drawn("circle 640 360 40 color=red");
        assert_eq!(
            scene.drawings[0].prims,
            [Prim::Ellipse {
                rect: [960.75 - 60.0, 540.75 - 60.0, 120.0, 120.0],
                color: color("red").unwrap(),
                width: 3.0
            }]
        );
        // A Private-mode frame of a window at 400,300: offset by the region.
        let mut scene = Scene::default();
        let map = Map {
            region: [400.0, 300.0, 640.0, 360.0],
            frame: [1280, 720],
        };
        scene
            .apply(&line("point 0 0 \"x\""), map, None, Instant::now())
            .unwrap();
        assert!(matches!(scene.prims()[0], Prim::Disc { x, y, .. } if x == 400.25 && y == 300.25));
    }

    #[test]
    fn element_lines_use_the_elements_rect_and_need_it() {
        let mut scene = Scene::default();
        let now = Instant::now();
        assert_eq!(scene.apply(&line("box #7"), MAP, None, now), Err("stale_target".into()));
        scene
            .apply(&line("box #7 \"Name\""), MAP, Some([100, 100, 200, 20]), now)
            .unwrap();
        assert_eq!(
            scene.drawings[0].prims[0],
            Prim::Rect {
                rect: [146.0, 146.0, 308.0, 38.0],
                color: ACCENT,
                width: 3.0
            }
        );
        scene
            .apply(&line("point #7"), MAP, Some([100, 100, 200, 20]), now)
            .unwrap();
        assert!(
            scene
                .prims()
                .iter()
                .any(|p| matches!(p, Prim::Disc { x, y, .. } if *x == 300.0 && *y == 165.0))
        );
    }

    #[test]
    fn drawings_fade_unless_kept_and_ids_replace() {
        let t0 = Instant::now();
        let mut scene = Scene::default();
        scene.apply(&line("circle 10 10 5"), MAP, None, t0).unwrap();
        scene.apply(&line("circle 20 20 5 keep"), MAP, None, t0).unwrap();
        scene.apply(&line("answer \"Read me\""), MAP, None, t0).unwrap();
        scene.apply(&line("point 5 5 \"here\""), MAP, None, t0).unwrap();
        scene.acted_at(1.0, 1.0, t0);
        assert!(!scene.expire(t0 + Duration::from_secs(1)));
        assert!(scene.expire(t0 + Duration::from_secs(2)), "the ring goes first");
        assert!(scene.expire(t0 + FADE));
        assert_eq!(scene.drawings.len(), 2, "the kept circle and the answer stay");
        assert!(scene.expire(t0 + POINTER_FADE));
        assert!(scene.expire(t0 + ANSWER_FADE));
        assert_eq!(scene.drawings.len(), 1);
        assert!(scene.drawings[0].keep);
        // The same @id moves the drawing; a new answer replaces the old one.
        scene.apply(&line("label 10 10 \"a\" @tag"), MAP, None, t0).unwrap();
        scene.apply(&line("label 90 90 \"b\" @tag"), MAP, None, t0).unwrap();
        scene.apply(&line("answer \"one\""), MAP, None, t0).unwrap();
        scene.apply(&line("answer \"two\""), MAP, None, t0).unwrap();
        assert_eq!(scene.drawings.len(), 3);
        scene.apply(&line("erase @tag"), MAP, None, t0).unwrap();
        assert_eq!(scene.drawings.len(), 2);
        scene.apply(&line("clear"), MAP, None, t0).unwrap();
        assert!(scene.drawings.is_empty() && scene.prims().is_empty());
    }

    #[test]
    fn what_the_agent_says_is_a_caption_that_fades() {
        let t0 = Instant::now();
        let mut scene = Scene {
            screen: [0.0, 0.0, 1920.0, 1080.0],
            ..Default::default()
        };
        scene.set_caption("  Opening   Notepad\nfor you. ", t0);
        let v = scene.version;
        scene.set_caption("Opening Notepad for you.", t0 + Duration::from_secs(5));
        assert_eq!(scene.version, v, "the same words do not repaint");
        assert!(
            matches!(&scene.prims()[0], Prim::Note { x, y, text, center: true, .. } if *x == 960.0 && *y == 950.0 && text == "Opening Notepad for you.")
        );
        assert!(
            !scene.expire(t0 + Duration::from_secs(12)),
            "8 s after the last update, not the first"
        );
        scene.expire(t0 + Duration::from_secs(13));
        assert!(scene.prims().is_empty());
        // A long reply shows its newest part, from a word start.
        let long = "word ".repeat(100);
        scene.set_caption(&long, t0);
        let Prim::Note { text, .. } = &scene.prims()[0] else {
            panic!()
        };
        assert!(text.starts_with("...word") && text.chars().count() <= 243, "{text}");
        scene.set_caption(" ", t0);
        assert!(scene.prims().is_empty());
    }

    #[test]
    fn the_protocols_limits_hold() {
        let now = Instant::now();
        let mut scene = Scene::default();
        for i in 0..MAX_KEPT {
            scene
                .apply(&line(&format!("circle {i} 10 5 keep")), MAP, None, now)
                .unwrap();
        }
        assert_eq!(
            scene.apply(&line("circle 99 10 5 keep"), MAP, None, now),
            Err("draw_limit".into())
        );
        for i in 0..40 {
            scene.apply(&line(&format!("circle {i} 50 5")), MAP, None, now).unwrap();
        }
        assert_eq!(scene.drawings.len(), MAX_DRAWINGS);
        assert_eq!(
            scene.drawings.iter().filter(|g| g.keep).count(),
            MAX_KEPT,
            "kept ones are never pushed out"
        );
        // erase by area removes what is anchored inside it.
        scene.apply(&line("erase 0 0 1280 30"), MAP, None, now).unwrap();
        assert_eq!(scene.drawings.len(), MAX_DRAWINGS - MAX_KEPT);
    }

    #[test]
    fn the_status_pill_and_version_follow_changes() {
        let mut scene = Scene {
            screen: [0.0, 0.0, 1920.0, 1080.0],
            ..Default::default()
        };
        assert!(scene.prims().is_empty());
        let v = scene.version;
        scene.set_status(Status::Listening);
        scene.set_status(Status::Listening);
        assert_eq!(scene.version, v + 1, "only a change repaints");
        assert!(
            matches!(&scene.prims()[0], Prim::Note { x, center: true, text, .. } if *x == 960.0 && text.starts_with("Listening"))
        );
        scene.set_status(Status::Idle);
        assert!(scene.prims().is_empty());
        // The transparent colour is never drawn with, and marks are plain text.
        assert_ne!(color("#ff00fe"), Some(KEY));
        assert_eq!(
            plain("## How\n1. Open **File**\n2. Click `Save`"),
            "How\n1. Open File\n2. Click Save"
        );
        // A curved arrow: a shaft and a head that ends on the target.
        let scene = drawn("arrow 0 0 100 0");
        assert!(matches!(&scene.drawings[0].prims[1], Prim::Line { pts, .. } if pts[1] == MAP.pt(100, 0)));
    }
    #[test]
    fn the_pill_says_what_the_agent_is_doing() {
        assert_eq!(step_text("click 640 470").as_deref(), Some("Clicking"));
        assert_eq!(step_text("click 640 470 right").as_deref(), Some("Right-clicking"));
        assert_eq!(step_text("double 640 470").as_deref(), Some("Double-clicking"));
        assert_eq!(step_text(r#"type "google.com""#).as_deref(), Some("Typing google.com"));
        assert_eq!(step_text("press ctrl+l").as_deref(), Some("Pressing ctrl+l"));
        assert_eq!(step_text(r#"open "Brave""#).as_deref(), Some("Opening Brave"));
        assert_eq!(
            step_text(r#"open "snap top right""#).as_deref(),
            Some("Placing the window top right")
        );
        assert_eq!(step_text("scroll 10 10 0 360").as_deref(), Some("Scrolling"));
        let long = step_text(r#"type "best restaurant near me in Barcelona Spain""#).unwrap();
        assert_eq!(long, "Typing best restaurant near me in B...");
        assert_eq!(
            step_text(r#"box 1 2 3 4 "Click here""#),
            None,
            "a drawing is not a step"
        );
        assert_eq!(step_text("wait 500"), None);

        let pill = |s: &Scene| {
            s.prims()
                .into_iter()
                .filter_map(|p| match p {
                    Prim::Note { text, y, .. } if y < 60.0 => Some(text),
                    _ => None,
                })
                .next()
        };
        let mut scene = Scene {
            screen: [0.0, 0.0, 1920.0, 1080.0],
            ..Default::default()
        };
        scene.set_status(Status::Working);
        assert_eq!(pill(&scene).as_deref(), Some("Working...  Esc twice stops"));
        let before = scene.version;
        scene.set_step(Some("Typing google.com"));
        assert!(scene.version > before, "the window repaints");
        assert_eq!(pill(&scene).as_deref(), Some("Typing google.com  (Esc twice stops)"));
        scene.set_step(Some(&"x".repeat(200)));
        assert!(pill(&scene).unwrap().chars().count() <= STEP_CHARS + 22);
        // The job ends: the next one does not start with the old step.
        scene.set_status(Status::Live);
        scene.set_status(Status::Working);
        assert_eq!(pill(&scene).as_deref(), Some("Working...  Esc twice stops"));
    }
    #[test]
    fn big_writing_is_a_label_with_a_size() {
        let map = Map {
            region: [0.0, 0.0, 1280.0, 720.0],
            frame: [1280, 720],
        };
        let note = |line: &str| {
            let mut scene = Scene::default();
            scene
                .apply(&parse(line).unwrap().unwrap(), map, None, Instant::now())
                .unwrap();
            scene.drawings[0]
                .prims
                .iter()
                .find_map(|p| match p {
                    Prim::Note { size, max_w, .. } => Some((*size, *max_w)),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(note(r#"label 300 300 "Paper" keep"#), (15, 360.0));
        let (size, max_w) = note(r#"label 300 300 "PAPER" size=120 keep"#);
        assert_eq!(size, 120);
        assert!(max_w >= 1200.0, "one line, not wrapped letter by letter");
        assert_eq!(note(r#"label 300 300 "x" size=9000"#).0, 200, "clamped");
        assert!(parse(r#"label 300 300 "x" size=big"#).unwrap().is_err());
        // A game board and its marks fit: forty kept drawings.
        const { assert!(MAX_KEPT >= 40 && MAX_DRAWINGS > MAX_KEPT) };
    }
}
