//! `open "Name"` in drive mode: find the app the way the Start menu does and
//! start it, instead of pressing Win, typing and pressing Return (one line
//! instead of a whole turn). Pure: which shortcut a name means; the backend
//! only starts it (`win::input`).
//!
//! A name is an app's name and nothing else: no path, drive, URL or
//! arguments, so this never runs a file the model points at. What it can
//! start is what the user's own Start menu can: a shortcut under the Start
//! menu's Programs folders, or a name Windows itself resolves (notepad, calc,
//! chrome: App Paths).

use std::path::{Path, PathBuf};
use std::time::Duration;

pub const NOT_FOUND: &str = "open_not_found";
/// `open` started the app, but its window did not come in front.
pub const NOT_FRONT: &str = kaarya_client_core::backend::OPEN_NOT_FRONT;
const MAX_DEPTH: usize = 4;
const MAX_SHORTCUTS: usize = 4000;

/// Letters, digits, spaces and `. - _ + '`, at most 64 characters.
pub fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.chars().count() <= 64
        && n.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_' | '+' | '\''))
        && n.chars().any(char::is_alphanumeric)
}

/// The Start menu's Programs folders: everyone's and the user's.
pub fn start_menu_dirs(program_data: Option<&str>, app_data: Option<&str>) -> Vec<PathBuf> {
    [program_data, app_data]
        .into_iter()
        .flatten()
        .filter(|root| !root.is_empty())
        .map(|root| {
            Path::new(root)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
        })
        .collect()
}

/// Every shortcut (`.lnk`) under `dirs`, as (name without extension, path).
pub fn shortcuts(dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            if out.len() >= MAX_SHORTCUTS {
                return;
            }
            let path = e.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    walk(&path, depth + 1, out);
                }
            } else if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                out.push((stem.to_string(), path.clone()));
            }
        }
    }
    let mut out = Vec::new();
    for d in dirs {
        walk(d, 0, &mut out);
    }
    out
}

/// Browsers: `open "Brave"` while Brave runs brings its window forward
/// instead of starting it again. Seen on a real PC: started again, a browser
/// opens a second window; the music stayed in the first, and every later
/// `open "Brave"` made one more. Other apps start as the Start menu would
/// (a new Notepad window never types into the document the user has open).
pub fn reuses_window(name: &str) -> bool {
    let w = words(name);
    let w: Vec<&str> = w.iter().map(String::as_str).collect();
    matches!(
        w.as_slice(),
        ["brave"]
            | ["brave", "browser"]
            | ["chrome"]
            | ["google", "chrome"]
            | ["edge"]
            | ["microsoft", "edge"]
            | ["firefox"]
            | ["mozilla", "firefox"]
            | ["opera"]
            | ["vivaldi"]
    )
}

/// `open "window WORDS"` brings an open window forward by words of its
/// title or its program ("window moon night drive", "window notepad"); it starts
/// nothing. None: not a window line. Err: no words after `window`.
pub fn window_words(name: &str) -> Option<Result<Vec<String>, String>> {
    let all = words(name);
    if all.first().map(String::as_str) != Some("window") {
        return None;
    }
    Some(if all.len() < 2 {
        Err(format!("{NOT_FOUND}: write words from the window's title after window"))
    } else {
        Ok(all[1..].to_vec())
    })
}

/// Does a window with this title, of the program at `image`, have every one
/// of `want` (from [`window_words`]) as a word, or the start of a word, of
/// its title or program name?
pub fn window_has(want: &[String], title: &str, image: &str) -> bool {
    let mut have = words(title);
    have.push(stem(image));
    !want.is_empty() && want.iter().all(|w| have.iter().any(|h| h.starts_with(w.as_str())))
}

/// How many open windows client.state lists, top first.
pub const WINDOW_LIST: usize = 10;

/// One line of that list: the title and program, and `[minimized]`.
pub fn window_label(title: &str, image: &str, minimized: bool) -> String {
    let label = front_label(title, image);
    if minimized {
        format!("{label} [minimized]")
    } else {
        label
    }
}

/// `open "snap ..."` could not place the front window.
pub const SNAP_FAILED: &str = "snap_failed";
/// `open "volume N"` could not set the speakers.
pub const VOLUME_FAILED: &str = "volume_failed";

/// `open "volume 50"` sets the speakers to that percent; it starts nothing
/// (like `snap`, it rides on `open`). None: not a volume line. Seen on a
/// real PC: "set volume to 50%" took the planner 7 steps and 16 seconds of
/// dragging a slider in Settings.
pub fn volume(name: &str) -> Option<Result<u8, String>> {
    let all = words(name);
    if all.first().map(String::as_str) != Some("volume") {
        return None;
    }
    let rest: Vec<&str> = all[1..]
        .iter()
        .map(String::as_str)
        .filter(|w| !["to", "at", "percent", "level"].contains(w))
        .collect();
    Some(match rest.as_slice() {
        [n] => match n.parse::<u8>() {
            Ok(p) if p <= 100 => Ok(p),
            _ => Err(format!("{VOLUME_FAILED}: the volume is a number from 0 to 100")),
        },
        _ => Err(format!("{VOLUME_FAILED}: write the volume as a number from 0 to 100")),
    })
}

/// Where `open "snap top right"` puts the front window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
    Max,
    /// Out of the way, on the taskbar.
    Min,
}

/// Window placement rides on `open`, so it needs no new command: a name
/// that starts with the word "snap" places the front window instead of
/// starting an app (`open "snap left"`, `open "snap top right"`, `open "snap
/// maximize"`). None: not a snap line. Seen on a real PC: arranging four
/// windows with win+arrow keys took 21 turns and never finished, because
/// Windows answers each of those keys with its own picker.
pub fn snap(name: &str) -> Option<Result<Slot, String>> {
    let all = words(name);
    if all.first().map(String::as_str) != Some("snap") {
        return None;
    }
    let filler = [
        "to", "the", "half", "corner", "side", "quarter", "window", "of", "screen",
    ];
    let place = all[1..]
        .iter()
        .map(String::as_str)
        .filter(|w| !filler.contains(w))
        .collect::<Vec<_>>()
        .join(" ");
    Some(Ok(match place.as_str() {
        "left" => Slot::Left,
        "right" => Slot::Right,
        "top" | "up" | "upper" => Slot::Top,
        "bottom" | "down" | "lower" => Slot::Bottom,
        "top left" | "left top" | "upper left" => Slot::TopLeft,
        "top right" | "right top" | "upper right" => Slot::TopRight,
        "bottom left" | "left bottom" | "lower left" => Slot::BottomLeft,
        "bottom right" | "right bottom" | "lower right" => Slot::BottomRight,
        "center" | "centre" | "middle" => Slot::Center,
        "max" | "maximize" | "maximise" | "full" | "fullscreen" => Slot::Max,
        "min" | "minimize" | "minimise" => Slot::Min,
        _ => {
            return Some(Err(format!(
                "{SNAP_FAILED}: no such place {place:?}; use left, right, top, bottom, top left, top right, \
                 bottom left, bottom right, center, maximize or minimize"
            )));
        }
    }))
}

/// The rectangle [x, y, width, height] of a slot in the work area
/// [left, top, right, bottom] (the screen without the taskbar).
pub fn slot_rect(slot: Slot, work: [i32; 4]) -> [i32; 4] {
    let [l, t, r, b] = work;
    let (w, h) = ((r - l).max(2), (b - t).max(2));
    let (hw, hh) = (w / 2, h / 2);
    match slot {
        Slot::Left => [l, t, hw, h],
        Slot::Right => [l + hw, t, w - hw, h],
        Slot::Top => [l, t, w, hh],
        Slot::Bottom => [l, t + hh, w, h - hh],
        Slot::TopLeft => [l, t, hw, hh],
        Slot::TopRight => [l + hw, t, w - hw, hh],
        Slot::BottomLeft => [l, t + hh, hw, h - hh],
        Slot::BottomRight => [l + hw, t + hh, w - hw, h - hh],
        Slot::Center => [l + w / 5, t + h * 3 / 20, w * 3 / 5, h * 7 / 10],
        Slot::Max | Slot::Min => [l, t, w, h],
    }
}

/// A page of Windows Settings by its name: what `open "Display settings"` or
/// `open "Windows Update"` shows, in one step instead of a walk through the
/// Settings app. Fixed pages only (Microsoft's `ms-settings:` list), never
/// built from the request. The name must say "settings" unless it is a
/// page's own full name, so `open "Mouse"` stays an app lookup.
pub fn settings_page(name: &str) -> Option<&'static str> {
    let all = words(name);
    let says_settings = all.iter().any(|w| w == "settings" || w == "setting");
    let skip = ["settings", "setting", "windows", "the", "and", "page", "my", "this"];
    let key = all
        .iter()
        .map(String::as_str)
        .filter(|w| !skip.contains(w))
        .collect::<Vec<_>>()
        .join(" ");
    let pages: &[(&str, &[&str])] = &[
        ("ms-settings:windowsupdate", &["update", "updates"]),
        ("ms-settings:windowsdefender", &["security", "defender", "antivirus"]),
        (
            "ms-settings:appsfeatures",
            &["installed apps", "apps", "apps features", "uninstall"],
        ),
        ("ms-settings:defaultapps", &["default apps"]),
        ("ms-settings:startupapps", &["startup apps", "startup"]),
        ("ms-settings:about", &["about", "about pc", "system info"]),
        ("ms-settings:nightlight", &["night light"]),
        ("ms-settings:lockscreen", &["lock screen"]),
        (
            "ms-settings:dateandtime",
            &["date time", "date", "time", "clock", "time zone"],
        ),
        (
            "ms-settings:display",
            &["display", "screen", "resolution", "brightness", "scale"],
        ),
        (
            "ms-settings:sound",
            &["sound", "volume", "audio", "speaker", "speakers"],
        ),
        ("ms-settings:notifications", &["notifications", "notification"]),
        (
            "ms-settings:powersleep",
            &["power", "power sleep", "sleep", "battery", "power battery"],
        ),
        ("ms-settings:storagesense", &["storage", "disk space"]),
        ("ms-settings:multitasking", &["multitasking", "snap"]),
        ("ms-settings:clipboard", &["clipboard"]),
        ("ms-settings:bluetooth", &["bluetooth", "bluetooth devices", "devices"]),
        ("ms-settings:printers", &["printers", "printer", "printers scanners"]),
        ("ms-settings:mousetouchpad", &["mouse"]),
        ("ms-settings:devices-touchpad", &["touchpad"]),
        ("ms-settings:typing", &["typing", "keyboard"]),
        ("ms-settings:network-wifi", &["wifi", "wi fi"]),
        (
            "ms-settings:network-status",
            &["network", "internet", "network internet", "network status"],
        ),
        ("ms-settings:network-vpn", &["vpn"]),
        ("ms-settings:network-airplanemode", &["airplane mode", "flight mode"]),
        ("ms-settings:network-mobilehotspot", &["hotspot", "mobile hotspot"]),
        ("ms-settings:personalization", &["personalization", "personalisation"]),
        (
            "ms-settings:personalization-background",
            &["background", "wallpaper", "desktop background", "desktop wallpaper"],
        ),
        (
            "ms-settings:personalization-colors",
            &[
                "colors",
                "colours",
                "color",
                "colour",
                "dark mode",
                "light mode",
                "accent color",
            ],
        ),
        ("ms-settings:themes", &["themes", "theme"]),
        ("ms-settings:personalization-start", &["start", "start menu"]),
        ("ms-settings:taskbar", &["taskbar"]),
        ("ms-settings:fonts", &["fonts", "font"]),
        ("ms-settings:yourinfo", &["account", "accounts", "your info"]),
        ("ms-settings:signinoptions", &["sign in", "sign in options", "signin"]),
        (
            "ms-settings:regionlanguage",
            &["language", "language region", "region language"],
        ),
        ("ms-settings:privacy", &["privacy", "privacy security"]),
        ("ms-settings:privacy-webcam", &["camera privacy", "camera"]),
        ("ms-settings:privacy-microphone", &["microphone privacy", "microphone"]),
        ("ms-settings:recovery", &["recovery"]),
        ("ms-settings:troubleshoot", &["troubleshoot", "troubleshooting"]),
        ("ms-settings:gaming-gamemode", &["game mode", "gaming"]),
        (
            "ms-settings:easeofaccess-mousepointer",
            &["mouse pointer", "cursor", "pointer"],
        ),
        ("ms-settings:optionalfeatures", &["optional features"]),
    ];
    // A page's own full name works without the word "settings"; a word that
    // is also an app's name (Mouse, Camera, Clock) does not.
    let own_name = [
        "installed apps",
        "default apps",
        "startup apps",
        "optional features",
        "night light",
        "lock screen",
        "about pc",
        "date time",
        "airplane mode",
        "mobile hotspot",
        "dark mode",
    ]
    .contains(&key.as_str())
        || (all.first().is_some_and(|w| w == "windows")
            && ["update", "updates", "security", "defender"].contains(&key.as_str()));
    if !says_settings && !own_name {
        return None;
    }
    pages
        .iter()
        .find(|(_, names)| names.contains(&key.as_str()))
        .map(|(page, _)| *page)
}

/// Apps with no Start menu shortcut that Windows starts by another name
/// (Store apps and system tools): what `open "Calculator"` runs. Fixed
/// names only, never built from the request.
pub fn alias(name: &str) -> Option<&'static str> {
    if let Some(page) = settings_page(name) {
        return Some(page);
    }
    Some(match words(name).join(" ").as_str() {
        "calculator" | "calc" => "calc",
        "paint" | "ms paint" => "mspaint",
        "file explorer" | "explorer" | "files" | "windows explorer" => "explorer",
        "settings" | "windows settings" => "ms-settings:",
        "task manager" => "taskmgr",
        "command prompt" | "cmd" => "cmd",
        "snipping tool" => "snippingtool",
        "notepad" => "notepad",
        "edge" | "microsoft edge" => "msedge",
        "word" | "microsoft word" => "winword",
        "excel" | "microsoft excel" => "excel",
        "powerpoint" | "microsoft powerpoint" => "powerpnt",
        "outlook" | "microsoft outlook" => "outlook",
        "chrome" | "google chrome" => "chrome",
        "character map" | "charmap" => "charmap",
        // The user's own folders and Windows' places, by their fixed shell names.
        "downloads" | "downloads folder" => "shell:Downloads",
        "documents" | "documents folder" | "my documents" => "shell:Personal",
        "pictures" | "pictures folder" | "my pictures" => "shell:My Pictures",
        "music folder" | "my music" => "shell:My Music",
        "videos folder" | "my videos" => "shell:My Video",
        "desktop folder" => "shell:Desktop",
        "recycle bin" => "shell:RecycleBinFolder",
        "this pc" | "my computer" => "shell:MyComputerFolder",
        "control panel" => "control",
        // Windows' own tools, by their fixed program names (none takes an argument).
        "device manager" => "devmgmt.msc",
        "disk management" => "diskmgmt.msc",
        "services" => "services.msc",
        "event viewer" => "eventvwr.msc",
        "computer management" => "compmgmt.msc",
        "task scheduler" => "taskschd.msc",
        "performance monitor" => "perfmon",
        "resource monitor" => "resmon",
        "system information" => "msinfo32",
        "network connections" => "ncpa.cpl",
        "programs and features" => "appwiz.cpl",
        "disk cleanup" => "cleanmgr",
        "on screen keyboard" => "osk",
        "magnifier" => "magnify",
        "remote desktop" | "remote desktop connection" => "mstsc",
        // Apps from the Store have no Start menu shortcut file: their own fixed addresses.
        "camera" => "microsoft.windows.camera:",
        "photos" | "microsoft photos" => "ms-photos:",
        "clock" => "ms-clock:",
        "microsoft store" | "store" => "ms-windows-store:",
        _ => return site(name),
    })
}

/// Websites people open by name, at their fixed addresses: `open "YouTube"`
/// hands the address to the default browser (a new tab when it is running).
/// A table, never an address built from the request. Seen on a real PC:
/// "open YouTube" found no app, and the planner took 7 seconds to open a
/// browser and type the address.
pub fn site(name: &str) -> Option<&'static str> {
    Some(match words(name).join(" ").as_str() {
        // The user's default browser, whichever it is.
        "browser" | "web browser" | "default browser" | "internet" => "https://www.google.com/",
        "youtube" => "https://www.youtube.com/",
        "gmail" => "https://mail.google.com/",
        "google" => "https://www.google.com/",
        "google maps" => "https://maps.google.com/",
        "google drive" => "https://drive.google.com/",
        "google docs" => "https://docs.google.com/",
        "google sheets" => "https://sheets.google.com/",
        "google calendar" => "https://calendar.google.com/",
        "whatsapp" | "whatsapp web" => "https://web.whatsapp.com/",
        "facebook" => "https://www.facebook.com/",
        "instagram" => "https://www.instagram.com/",
        "linkedin" => "https://www.linkedin.com/",
        "amazon" => "https://www.amazon.in/",
        "flipkart" => "https://www.flipkart.com/",
        "netflix" => "https://www.netflix.com/",
        "hotstar" => "https://www.hotstar.com/",
        "chatgpt" => "https://chatgpt.com/",
        "claude" => "https://claude.ai/",
        "github" => "https://github.com/",
        "wikipedia" => "https://www.wikipedia.org/",
        "reddit" => "https://www.reddit.com/",
        _ => return None,
    })
}

/// The word a site's window title carries once the page is there (and, while
/// it loads, its address does): "whatsapp web" shows as "WhatsApp".
fn site_word(name: &str) -> Option<String> {
    site(name)?;
    let all = words(name);
    if all.iter().any(|w| w == "browser" || w == "internet") {
        return Some("google".to_string()); // the page the default browser is opened on
    }
    let skip = ["google", "web"];
    all.iter()
        .find(|w| !skip.contains(&w.as_str()))
        .or(all.first())
        .cloned()
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn stem(image: &str) -> String {
    let file = image.rsplit(['\\', '/']).next().unwrap_or(image);
    words(file.rsplit_once('.').map_or(file, |(s, _)| s)).concat()
}

/// Is a window with this title, of the program at `image`, the app that
/// `open "name"` asks for? By the program's file name (brave.exe for
/// "Brave", msedge.exe for "Edge"), or by the app name that ends the title
/// ("Untitled - Notepad") or is all of it ("Calculator"). A page or a file
/// that only mentions the name ("How to use Notepad - Brave") is not it.
pub fn is_app(name: &str, title: &str, image: &str) -> bool {
    let want = words(name);
    if want.is_empty() {
        return false;
    }
    let joined = want.concat();
    let program = stem(image);
    if alias(name).is_some_and(|a| a.starts_with("ms-settings:")) {
        // A Settings page: the Settings app, whatever page its title names.
        return program == "systemsettings" || words(title) == ["settings"];
    }
    if alias(name).is_some_and(|a| a.starts_with("shell:")) {
        // A folder: a File Explorer window, whether or not its title says so.
        return program == "explorer";
    }
    if let Some(word) = site_word(name) {
        // A website: a window whose title (the page's, or the address while
        // it loads) has the site's word, in whichever browser is the default.
        return words(title)
            .iter()
            .any(|w| *w == word || (word.len() >= 5 && w.contains(&word)));
    }
    if program.len() >= 3 && joined.len() >= 3 && (program.contains(&joined) || joined.contains(&program)) {
        return true;
    }
    if alias(name).is_some_and(|a| words(a).concat() == program) {
        return true;
    }
    let title = title
        .replace(" \u{2013} ", " - ")
        .replace(" \u{2014} ", " - ")
        .replace(" | ", " - ");
    let mut parts = title.rsplit(" - ");
    let last = words(parts.next().unwrap_or(""));
    if parts.next().is_some() {
        want.iter().all(|w| last.contains(w))
    } else {
        last == want
    }
}

/// A window of Windows itself that takes the keyboard for a moment (the
/// taskbar, the desktop, Start, search, the lock screen): never the app
/// `open` started. A File Explorer folder window is an app window.
pub fn is_shell(image: &str, class: &str) -> bool {
    match stem(image).as_str() {
        "explorer" => class != "CabinetWClass",
        "searchhost" | "startmenuexperiencehost" | "shellexperiencehost" | "textinputhost" | "lockapp" => true,
        _ => false,
    }
}

/// The front window at one look: its handle, title, program and class.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    pub hwnd: isize,
    pub title: String,
    pub image: String,
    pub class: String,
    /// One of this process's own windows.
    pub ours: bool,
    /// The window did not exist when `open` started the app.
    pub new: bool,
}

/// What `open` does after a look at the front window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// The opened app has the keyboard: the next line may type.
    Front,
    Wait,
    /// Still behind: bring the app's window forward, then look again.
    Nudge,
    /// It never came forward: `open` fails with [`NOT_FRONT`].
    GiveUp,
}

/// `open` waits here until the app it started is the front window. It is
/// in front when the front window is that app's (by name), or is a window
/// that did not exist before the open, for [`FrontWait::SETTLE`]. Another
/// window that merely took the keyboard meanwhile is not the app. Windows
/// keeps an app behind when it is started while another app has the
/// keyboard, so after [`FrontWait::NUDGE_EVERY`] the caller brings it
/// forward, and after [`FrontWait::LIMIT`] the open fails: nothing is typed
/// into the window that stayed in front.
pub struct FrontWait {
    name: String,
    before: isize,
    seen: Option<(isize, Duration)>,
    nudges: u32,
}

impl FrontWait {
    pub const LIMIT: Duration = Duration::from_secs(8);
    pub const SETTLE: Duration = Duration::from_millis(150);
    pub const NUDGE_EVERY: Duration = Duration::from_millis(1200);
    pub const NUDGES: u32 = 4;
    /// The app was in front already: give its new window this long to show.
    pub const ALREADY: Duration = Duration::from_millis(500);

    pub fn new(name: &str, before: isize) -> Self {
        FrontWait {
            name: name.to_string(),
            before,
            seen: None,
            nudges: 0,
        }
    }

    pub fn look(&mut self, elapsed: Duration, front: Option<&Seen>) -> Step {
        let ok = front.is_some_and(|f| {
            let real = f.hwnd != 0 && !f.ours && !is_shell(&f.image, &f.class);
            let named = is_app(&self.name, &f.title, &f.image);
            let was_front = f.hwnd == self.before;
            real && (f.new || (named && (!was_front || elapsed >= Self::ALREADY)))
        });
        if let (true, Some(f)) = (ok, front) {
            match self.seen {
                Some((h, since)) if h == f.hwnd => {
                    if elapsed.saturating_sub(since) >= Self::SETTLE {
                        return Step::Front;
                    }
                }
                _ => self.seen = Some((f.hwnd, elapsed)),
            }
            return Step::Wait;
        }
        self.seen = None;
        if elapsed >= Self::LIMIT {
            Step::GiveUp
        } else if self.nudges < Self::NUDGES && elapsed >= Self::NUDGE_EVERY * (self.nudges + 1) {
            self.nudges += 1;
            Step::Nudge
        } else {
            Step::Wait
        }
    }
}

/// Does a window at `window` [left, top, right, bottom] cover its whole
/// `monitor` exactly, as a full-screen app or video does? A maximized
/// window does not: it overhangs the edges and stops at the taskbar.
pub fn full_screen(window: [i32; 4], monitor: [i32; 4]) -> bool {
    monitor[2] > monitor[0] && monitor[3] > monitor[1] && window.iter().zip(monitor).all(|(w, m)| (w - m).abs() <= 1)
}

/// The front window for the planner: its title and its program. A long
/// title keeps both ends: the page or file is named first and the site or
/// app last. Seen on a real PC: a long video's title was cut before
/// "YouTube", so nothing knew the window was YouTube.
pub fn front_label(title: &str, image: &str) -> String {
    const MAX: usize = 60;
    const TAIL: usize = 19;
    let all: Vec<char> = title.trim().chars().collect();
    let title: String = if all.len() <= MAX {
        all.iter().collect()
    } else {
        let head: String = all[..MAX - TAIL - 3].iter().collect();
        let tail: String = all[all.len() - TAIL..].iter().collect();
        format!("{head} \u{2026} {tail}")
    };
    let program = image.rsplit(['\\', '/']).next().unwrap_or(image);
    let program = program.rsplit_once('.').map_or(program, |(s, _)| s);
    match (title.is_empty(), program.is_empty()) {
        (false, false) => format!("{title} ({program})"),
        (false, true) => title,
        _ => program.to_string(),
    }
}

/// The shortcut `name` means: the one called exactly that, else the shortest
/// one whose name has all of its words ("chrome" is "Google Chrome").
/// Uninstallers, help files and the like are never picked.
pub fn best<'a>(name: &str, shortcuts: &'a [(String, PathBuf)]) -> Option<&'a Path> {
    let want = words(name);
    if want.is_empty() {
        return None;
    }
    let skip = [
        "uninstall",
        "remove",
        "readme",
        "help",
        "manual",
        "license",
        "website",
        "documentation",
    ];
    let mut found: Option<(usize, &Path)> = None;
    for (stem, path) in shortcuts {
        let have = words(stem);
        if have.iter().any(|w| skip.contains(&w.as_str())) {
            continue;
        }
        if have == want {
            return Some(path);
        }
        if want.iter().all(|w| have.contains(w)) && found.is_none_or(|(n, _)| have.len() < n) {
            found = Some((have.len(), path));
        }
    }
    // "Settings" is Windows Settings, not a longer shortcut that contains
    // the word. Seen on a real PC: `open "Settings"` started "WSL Settings".
    // The same for every name with a fixed address (a folder, a Store app, a
    // website): only a shortcut called exactly that comes before it, so
    // "YouTube" is never "YouTube Music" and "Camera" never a camera tool.
    if alias(name).is_some_and(|a| a.contains(':')) {
        return None;
    }
    found.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_an_apps_name_and_nothing_else() {
        for ok in [
            "Brave",
            "Google Chrome",
            "Notepad++",
            "VLC media player",
            "7-Zip",
            "Word",
            "calc",
        ] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "  ",
            "C:\\Windows\\System32\\cmd.exe",
            "cmd /c del x",
            "..\\evil",
            "https://example.com",
            "shell:startup",
            "a|b",
            "notepad & calc",
            "\"quoted\"",
            "...",
            &"x".repeat(65),
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_start_menu_shortcut_with_that_name_wins() {
        let s = |names: &[&str]| -> Vec<(String, PathBuf)> {
            names
                .iter()
                .map(|n| (n.to_string(), PathBuf::from(format!("{n}.lnk"))))
                .collect()
        };
        let all = s(&[
            "Uninstall Brave",
            "Brave",
            "Google Chrome",
            "Chrome Remote Desktop Host",
            "Excel",
            "Visual Studio Code",
            "VLC media player",
            "VLC media player - reset preferences and cache files",
            "Notepad++ Help",
        ]);
        let pick = |name: &str| best(name, &all).map(|p| p.to_str().unwrap().to_string());
        assert_eq!(pick("brave").as_deref(), Some("Brave.lnk"));
        assert_eq!(
            pick("Chrome").as_deref(),
            Some("Google Chrome.lnk"),
            "the shortest name with the word"
        );
        assert_eq!(pick("google chrome").as_deref(), Some("Google Chrome.lnk"));
        assert_eq!(pick("vs code"), None, "not a guess");
        assert_eq!(pick("visual studio code").as_deref(), Some("Visual Studio Code.lnk"));
        assert_eq!(pick("VLC").as_deref(), Some("VLC media player.lnk"));
        assert_eq!(pick("notepad++"), None, "only its help file is there: never that");
        assert_eq!(pick("spotify"), None);
    }

    #[test]
    fn system_apps_have_fixed_names() {
        assert_eq!(alias("Calculator"), Some("calc"));
        assert_eq!(alias("  file   explorer "), Some("explorer"));
        assert_eq!(alias("Settings"), Some("ms-settings:"));
        assert_eq!(alias("Microsoft Word"), Some("winword"));
        assert_eq!(alias("Brave"), None);
        assert_eq!(alias("calculator; del"), None);
    }

    #[test]
    fn shortcuts_are_found_under_the_programs_folders() {
        let root = std::env::temp_dir().join(format!("kaarya-launch-{}", std::process::id()));
        let dirs = start_menu_dirs(Some(root.to_str().unwrap()), Some(""));
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].ends_with("Microsoft/Windows/Start Menu/Programs") || dirs[0].ends_with("Programs"));
        let sub = dirs[0].join("Brave Software");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("Brave.lnk"), b"").unwrap();
        std::fs::write(dirs[0].join("Notes.txt"), b"").unwrap();
        std::fs::write(dirs[0].join("Excel.LNK"), b"").unwrap();
        let mut found: Vec<String> = shortcuts(&dirs).into_iter().map(|(n, _)| n).collect();
        found.sort();
        assert_eq!(found, ["Brave", "Excel"]);
        assert!(shortcuts(&[root.join("missing")]).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn the_opened_app_is_told_by_its_program_or_the_end_of_its_title() {
        let brave = r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe";
        assert!(is_app("Brave", "YouTube - Brave", brave));
        assert!(is_app("Brave", "", brave));
        assert!(is_app(
            "Edge",
            "New tab - Personal - Microsoft Edge",
            r"C:\x\msedge.exe"
        ));
        assert!(is_app("Microsoft Edge", "", r"C:\x\msedge.exe")); // by its fixed name
        assert!(is_app("Notepad", "Untitled - Notepad", r"C:\Windows\notepad.exe"));
        assert!(is_app("Word", "Document1 - Word", r"C:\x\WINWORD.EXE"));
        assert!(is_app("PowerPoint", "Presentation1 - PowerPoint", r"C:\x\POWERPNT.EXE"));
        // A Store app: the frame's title, the app's own program.
        assert!(is_app(
            "Calculator",
            "Calculator",
            r"C:\Program Files\WindowsApps\x\CalculatorApp.exe"
        ));
        assert!(is_app(
            "Settings",
            "Settings",
            r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe"
        ));
        assert!(is_app("File Explorer", "Voice automation", r"C:\Windows\explorer.exe"));
        assert!(is_app(
            "VS Code",
            "main.rs - kaarya - Visual Studio Code",
            r"C:\x\Code.exe"
        ));
        // The window that was in front when Brave stayed behind: not Brave.
        assert!(!is_app(
            "Brave",
            "Claude",
            r"C:\Users\a\AppData\Local\AnthropicClaude\claude.exe"
        ));
        // A page or a folder that only mentions the name is not the app.
        assert!(!is_app("Notepad", "How to use Notepad - YouTube - Brave", brave));
        assert!(!is_app("Brave", "Brave downloads", r"C:\Windows\explorer.exe"));
        assert!(!is_app("", "Notepad", r"C:\Windows\notepad.exe"));
    }

    #[test]
    fn windows_own_surfaces_are_never_the_opened_app() {
        assert!(is_shell(r"C:\Windows\explorer.exe", "Shell_TrayWnd"));
        assert!(is_shell(r"C:\Windows\explorer.exe", "Progman"));
        assert!(!is_shell(r"C:\Windows\explorer.exe", "CabinetWClass"));
        assert!(is_shell(
            r"C:\Windows\SystemApps\x\SearchHost.exe",
            "Windows.UI.Core.CoreWindow"
        ));
        assert!(is_shell(r"C:\Windows\SystemApps\x\StartMenuExperienceHost.exe", ""));
        assert!(!is_shell(r"C:\x\brave.exe", "Chrome_WidgetWin_1"));
    }

    #[test]
    fn the_front_window_label_is_short() {
        assert_eq!(front_label("Claude", r"C:\x\claude.exe"), "Claude (claude)");
        assert_eq!(front_label("", r"C:\x\brave.exe"), "brave");
        assert_eq!(front_label(&"x".repeat(200), "").chars().count(), 60);
        // A long title keeps its end, where the site or the app is named.
        let long = "Lofi Beats to Study - Relaxing Piano (On public demand ) - YouTube - Personal - Microsoft Edge";
        let label = front_label(long, r"C:\x\msedge.exe");
        assert!(
            label.starts_with("Lofi Beats to Study - Relaxing Piano") && label.ends_with("Microsoft Edge (msedge)")
        );
        assert!(is_app("Edge", &label, r"C:\x\msedge.exe"));
        let tube = front_label(
            "Lofi Beats to Study - Relaxing Piano (On public demand ) - YouTube - Brave",
            "b.exe",
        );
        assert!(tube.to_lowercase().contains("youtube"), "{tube}");
    }
    fn seen(hwnd: isize, title: &str, image: &str) -> Seen {
        Seen {
            hwnd,
            title: title.into(),
            image: image.into(),
            class: "Chrome_WidgetWin_1".into(),
            ours: false,
            new: false,
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn open_waits_until_the_app_is_the_front_window() {
        let claude = seen(1, "Claude", r"C:\x\claude.exe");
        let brave = seen(2, "New Tab - Brave", r"C:\x\brave.exe");
        // The app comes forward by itself: front once it has stayed there.
        let mut w = FrontWait::new("Brave", 1);
        assert_eq!(w.look(ms(0), Some(&claude)), Step::Wait);
        assert_eq!(w.look(ms(300), Some(&brave)), Step::Wait);
        assert_eq!(w.look(ms(360), Some(&brave)), Step::Wait);
        assert_eq!(w.look(ms(460), Some(&brave)), Step::Front);
        // Seen on a real PC: Brave started behind the window that had the
        // keyboard. It is nudged forward, and only then is the open done.
        let mut w = FrontWait::new("Brave", 1);
        let mut steps = Vec::new();
        for t in (0..=1200).step_by(60) {
            steps.push(w.look(ms(t), Some(&claude)));
        }
        assert_eq!(steps.iter().filter(|s| **s == Step::Nudge).count(), 1);
        assert_eq!(steps.last(), Some(&Step::Nudge));
        assert!(steps[..steps.len() - 1].iter().all(|s| *s == Step::Wait));
        assert_eq!(w.look(ms(1260), Some(&brave)), Step::Wait);
        assert_eq!(w.look(ms(1420), Some(&brave)), Step::Front);
    }

    #[test]
    fn open_fails_when_the_app_never_comes_forward() {
        let claude = seen(1, "Claude", r"C:\x\claude.exe");
        let mut w = FrontWait::new("Brave", 1);
        let (mut nudges, mut t, mut last) = (0, 0, Step::Wait);
        while last != Step::GiveUp && t < 20_000 {
            last = w.look(ms(t), Some(&claude));
            assert_ne!(last, Step::Front, "never front: the keys would go to Claude");
            nudges += (last == Step::Nudge) as u32;
            t += 60;
        }
        assert_eq!((last, nudges), (Step::GiveUp, FrontWait::NUDGES));
        assert!(ms(t) >= FrontWait::LIMIT && ms(t) < FrontWait::LIMIT + ms(200));
        // No front window at all (the desktop is locked) is not front either.
        let mut w = FrontWait::new("Brave", 1);
        assert_eq!(w.look(ms(100), None), Step::Wait);
        assert_eq!(w.look(FrontWait::LIMIT, None), Step::GiveUp);
    }

    #[test]
    fn open_of_an_app_already_in_front_and_passing_windows() {
        // Brave was in front already: front after a moment, with no nudge.
        let brave = seen(2, "YouTube - Brave", r"C:\x\brave.exe");
        let mut w = FrontWait::new("Brave", 2);
        assert_eq!(w.look(ms(100), Some(&brave)), Step::Wait);
        assert_eq!(w.look(ms(520), Some(&brave)), Step::Wait);
        assert_eq!(w.look(ms(700), Some(&brave)), Step::Front);
        // The taskbar, Start and this program's own windows never count.
        let mut w = FrontWait::new("Notepad", 1);
        let taskbar = Seen {
            class: "Shell_TrayWnd".into(),
            ..seen(7, "", r"C:\Windows\explorer.exe")
        };
        let own = Seen {
            ours: true,
            ..seen(8, "Kaarya", r"C:\x\kaarya-windows.exe")
        };
        for t in [100, 300, 500, 700] {
            assert_eq!(w.look(ms(t), Some(&taskbar)), Step::Wait);
            assert_eq!(w.look(ms(t + 50), Some(&own)), Step::Wait);
        }
        // Another window that was already open takes the keyboard meanwhile:
        // it is not the app, however long it stays.
        let other = seen(3, "Something", r"C:\x\other.exe");
        assert_eq!(w.look(ms(800), Some(&other)), Step::Wait);
        assert_eq!(w.look(ms(1100), Some(&other)), Step::Wait);
        let notepad = seen(4, "Untitled - Notepad", r"C:\Windows\notepad.exe");
        assert_eq!(w.look(ms(1150), Some(&notepad)), Step::Wait);
        assert_eq!(w.look(ms(1300), Some(&notepad)), Step::Front);
        // An app whose window carries another name ("Files" shows the folder)
        // is told by its window being new.
        let mut w = FrontWait::new("Files", 1);
        let fresh = Seen {
            new: true,
            ..seen(9, "Documents", r"C:\x\FilesApp.exe")
        };
        assert_eq!(w.look(ms(400), Some(&fresh)), Step::Wait);
        assert_eq!(w.look(ms(600), Some(&fresh)), Step::Front);
    }
    #[test]
    fn settings_pages_open_by_name_and_app_names_are_left_alone() {
        for (name, page) in [
            ("Windows Update", "ms-settings:windowsupdate"),
            ("Windows Update settings", "ms-settings:windowsupdate"),
            ("Display settings", "ms-settings:display"),
            ("Wallpaper settings", "ms-settings:personalization-background"),
            ("background settings", "ms-settings:personalization-background"),
            ("Dark mode settings", "ms-settings:personalization-colors"),
            ("Bluetooth settings", "ms-settings:bluetooth"),
            ("Wi-Fi settings", "ms-settings:network-wifi"),
            ("Sound settings", "ms-settings:sound"),
            ("Date and time settings", "ms-settings:dateandtime"),
            ("Windows Security", "ms-settings:windowsdefender"),
            ("Installed apps", "ms-settings:appsfeatures"),
            ("Default apps", "ms-settings:defaultapps"),
            ("Night light", "ms-settings:nightlight"),
            ("Lock screen", "ms-settings:lockscreen"),
            ("About this PC", "ms-settings:about"),
            ("Mouse settings", "ms-settings:mousetouchpad"),
            ("Taskbar settings", "ms-settings:taskbar"),
        ] {
            assert_eq!(alias(name), Some(page), "{name}");
            assert!(valid_name(name), "{name}");
        }
        // Every name the planner's Windows sheet (prompt.py WINDOWS_PLAYBOOK) offers.
        for name in [
            "Display settings",
            "Sound settings",
            "Bluetooth settings",
            "Wi-Fi settings",
            "Network settings",
            "Wallpaper settings",
            "Colors settings",
            "Themes settings",
            "Lock screen",
            "Taskbar settings",
            "Start menu settings",
            "Notifications settings",
            "Power settings",
            "Storage settings",
            "Mouse settings",
            "Touchpad settings",
            "Keyboard settings",
            "Printers settings",
            "Date and time settings",
            "Language settings",
            "Privacy settings",
            "Accounts settings",
            "Multitasking settings",
            "Night light",
            "Windows Update",
            "Windows Security",
            "Installed apps",
            "Default apps",
            "Startup apps settings",
            "About this PC",
        ] {
            assert!(settings_page(name).is_some(), "{name}");
        }
        // The Settings app itself, and apps whose names are also setting words.
        assert_eq!(alias("Settings"), Some("ms-settings:"));
        for app in [
            "Mouse", "Clock", "Camera", "Sound", "Security", "Update", "Start", "Brave", "Display",
        ] {
            assert_eq!(settings_page(app), None, "{app}");
        }
        assert_eq!(settings_page("Bananas settings"), None);
        // Every page is one of the fixed ms-settings addresses: no spaces, nothing from the request.
        assert!(
            alias("Display settings")
                .unwrap()
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == ':' || c == '-')
        );
        // The Settings window is the opened page, whatever its title says.
        let settings = r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe";
        assert!(is_app("Display settings", "Settings", settings));
        assert!(is_app("Windows Update", "Settings", settings));
        assert!(!is_app("Display settings", "Display - Brave", r"C:\x\brave.exe"));
    }
    #[test]
    fn snap_lines_place_the_front_window_and_other_names_stay_apps() {
        assert_eq!(snap("snap left"), Some(Ok(Slot::Left)));
        assert_eq!(snap("Snap top right"), Some(Ok(Slot::TopRight)));
        assert_eq!(snap("snap to the bottom-right corner"), Some(Ok(Slot::BottomRight)));
        assert_eq!(snap("snap right half"), Some(Ok(Slot::Right)));
        assert_eq!(snap("snap maximize"), Some(Ok(Slot::Max)));
        assert_eq!(snap("snap minimize"), Some(Ok(Slot::Min)));
        assert_eq!(snap("snap center"), Some(Ok(Slot::Center)));
        let bad = snap("snap sideways").unwrap().unwrap_err();
        assert!(bad.starts_with("snap_failed") && bad.contains("top left"), "{bad}");
        assert!(snap("snap").unwrap().is_err());
        for app in ["Snapchat", "Snipping Tool", "Notepad", "Brave"] {
            assert_eq!(snap(app), None, "{app}");
        }
        assert!(valid_name("snap bottom right"));
        // A 1920 x 1080 screen with a 48 px taskbar: halves and quarters tile it exactly.
        let work = [0, 0, 1920, 1032];
        assert_eq!(slot_rect(Slot::Left, work), [0, 0, 960, 1032]);
        assert_eq!(slot_rect(Slot::Right, work), [960, 0, 960, 1032]);
        assert_eq!(slot_rect(Slot::TopRight, work), [960, 0, 960, 516]);
        assert_eq!(slot_rect(Slot::BottomRight, work), [960, 516, 960, 516]);
        assert_eq!(slot_rect(Slot::BottomLeft, work), [0, 516, 960, 516]);
        assert_eq!(slot_rect(Slot::Max, work), [0, 0, 1920, 1032]);
        // A second screen to the left, odd sizes: nothing lost to rounding.
        let [x, y, w, h] = slot_rect(Slot::BottomRight, [-1367, 10, 0, 779]);
        assert_eq!((x + w, y + h), (0, 779));
        let [cx, cy, cw, ch] = slot_rect(Slot::Center, work);
        assert!(cx > 0 && cy > 0 && cx + cw < 1920 && cy + ch < 1032);
    }
    #[test]
    fn settings_is_windows_settings_not_a_longer_shortcut() {
        let all = vec![
            ("WSL Settings".to_string(), PathBuf::from(r"C:\sm\WSL Settings.lnk")),
            ("Google Chrome".to_string(), PathBuf::from(r"C:\sm\Google Chrome.lnk")),
            ("Notepad".to_string(), PathBuf::from(r"C:\sm\Notepad.lnk")),
        ];
        // Seen on a real PC: `open "Settings"` started "WSL Settings".
        assert_eq!(best("Settings", &all), None);
        assert_eq!(alias("Settings"), Some("ms-settings:"));
        // A shortcut with exactly that name still wins, and other names still match loosely.
        assert_eq!(best("Notepad", &all), Some(Path::new(r"C:\sm\Notepad.lnk")));
        assert_eq!(best("WSL Settings", &all), Some(Path::new(r"C:\sm\WSL Settings.lnk")));
        assert_eq!(best("chrome", &all), Some(Path::new(r"C:\sm\Google Chrome.lnk")));
        assert_eq!(best("wsl", &all), Some(Path::new(r"C:\sm\WSL Settings.lnk")));
    }

    #[test]
    fn full_screen_is_told_from_maximized() {
        let monitor = [0, 0, 1920, 1080];
        assert!(full_screen([0, 0, 1920, 1080], monitor));
        // Maximized: overhangs by the frame and stops at the taskbar.
        assert!(!full_screen([-8, -8, 1928, 1040], monitor));
        // Maximized with a hidden taskbar still overhangs.
        assert!(!full_screen([-8, -8, 1928, 1088], monitor));
        assert!(!full_screen([0, 0, 960, 1080], monitor));
        assert!(!full_screen([0, 0, 0, 0], [0, 0, 0, 0]));
        assert!(full_screen([-1920, 0, 0, 1080], [-1920, 0, 0, 1080]), "a second screen");
    }
    #[test]
    fn volume_lines_set_the_speakers_and_folders_open_by_name() {
        assert_eq!(volume("volume 50"), Some(Ok(50)));
        assert_eq!(volume("Volume to 0 percent"), Some(Ok(0)));
        assert_eq!(volume("volume 100"), Some(Ok(100)));
        assert!(volume("volume 150").unwrap().unwrap_err().starts_with("volume_failed"));
        assert!(volume("volume").unwrap().is_err());
        assert!(volume("volume up").unwrap().is_err());
        assert_eq!(
            volume("Volume Mixer app"),
            Some(Err("volume_failed: write the volume as a number from 0 to 100".into()))
        );
        assert_eq!(volume("Notepad"), None);
        assert!(valid_name("volume 50"));
        assert_eq!(alias("Downloads"), Some("shell:Downloads"));
        assert_eq!(alias("recycle bin"), Some("shell:RecycleBinFolder"));
        assert_eq!(alias("This PC"), Some("shell:MyComputerFolder"));
        // The folder's window is File Explorer's, whatever its title.
        assert!(is_app(
            "Downloads",
            "Downloads - File Explorer",
            r"C:\Windows\explorer.exe"
        ));
        assert!(is_app("Downloads", "Downloads", r"C:\Windows\explorer.exe"));
        assert!(!is_app("Downloads", "Downloads - Brave", r"C:\x\brave.exe"));
    }
    #[test]
    fn a_running_browser_is_brought_forward_and_windows_are_found_by_their_words() {
        for name in [
            "Brave",
            "brave browser",
            "Google Chrome",
            "chrome",
            "Edge",
            "Microsoft Edge",
            "Firefox",
        ] {
            assert!(reuses_window(name), "{name}");
        }
        // A new Notepad window never types into the document the user has open.
        for name in ["Notepad", "Excel", "Brave Wallet", "Settings", "File Explorer"] {
            assert!(!reuses_window(name), "{name}");
        }
        assert_eq!(window_words("Notepad"), None);
        assert_eq!(window_words("Windows Security"), None, "an app, not a window line");
        assert!(window_words("window").unwrap().is_err());
        let want = window_words("window MOON Night Drive").unwrap().unwrap();
        assert_eq!(want, ["moon", "night", "drive"]);
        let brave = r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe";
        assert!(window_has(
            &want,
            "(537) MOON: Night Drive Mix | Synthwave Radio - YouTube - Brave",
            brave
        ));
        assert!(!window_has(&want, "New Tab - Brave", brave));
        let by = |w: &str, title: &str, image: &str| window_has(&window_words(w).unwrap().unwrap(), title, image);
        assert!(by("window brave", "New Tab - Brave", brave), "by the program");
        assert!(by("window notepad", "*notes - Notepad", r"C:\x\Notepad.exe"));
        assert!(by(
            "window edge",
            "Paris weather - Search - Personal - Microsoft\u{200b} Edge",
            r"C:\x\msedge.exe"
        ));
        assert!(by(
            "window setting",
            "Settings",
            r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe"
        ));
        assert!(!by("window excel", "*notes - Notepad", r"C:\x\Notepad.exe"));
        assert!(valid_name("window MOON Night Drive"));
        assert_eq!(
            window_label("Settings", r"C:\x\SystemSettings.exe", true),
            "Settings (SystemSettings) [minimized]"
        );
        assert_eq!(
            window_label("*notes - Notepad", r"C:\x\Notepad.exe", false),
            "*notes - Notepad (Notepad)"
        );
    }
    #[test]
    fn well_known_sites_and_store_apps_open_at_fixed_addresses() {
        assert_eq!(alias("YouTube"), Some("https://www.youtube.com/"));
        assert_eq!(alias("WhatsApp Web"), Some("https://web.whatsapp.com/"));
        assert_eq!(alias("Camera"), Some("microsoft.windows.camera:"));
        assert_eq!(alias("my bank"), None, "a table, never an address made from the words");
        // The default browser, and Windows' own tools, by fixed names.
        assert_eq!(alias("browser"), Some("https://www.google.com/"));
        assert!(is_app("browser", "Google - Brave", r"C:\x\brave.exe") && !is_app("browser", "Settings", "x.exe"));
        assert_eq!(alias("Device Manager"), Some("devmgmt.msc"));
        assert_eq!(alias("Resource Monitor"), Some("resmon"));
        assert!(is_app(
            "Device Manager",
            "Device Manager",
            r"C:\Windows\System32\mmc.exe"
        ));
        assert_eq!(
            alias("registry editor"),
            None,
            "not in the table: the planner cannot open it by name"
        );
        assert_eq!(site("youtube.com"), None);
        let brave = r"C:\x\brave.exe";
        // The page's title, or its address while it loads, in any browser.
        assert!(is_app("YouTube", "(537) YouTube - Brave", brave));
        assert!(is_app("YouTube", "youtube.com - Brave", brave));
        assert!(is_app(
            "youtube",
            "YouTube - Personal - Microsoft\u{200b} Edge",
            r"C:\x\msedge.exe"
        ));
        assert!(!is_app("YouTube", "New Tab - Brave", brave));
        assert!(is_app("WhatsApp Web", "WhatsApp - Brave", brave));
        assert!(is_app("Google Maps", "Google Maps - Brave", brave));
        assert!(is_app("Gmail", "Inbox (3) - someone@gmail.com - Gmail - Brave", brave));
        assert!(is_app("Hotstar", "JioHotstar - Watch TV Shows - Brave", brave));
        assert_eq!(
            alias("calendar"),
            None,
            "a bare word that may be an app of the PC is not a site"
        );
        let longer = vec![(
            "YouTube Music".to_string(),
            std::path::PathBuf::from(r"C:\s\YouTube Music.lnk"),
        )];
        assert!(best("YouTube", &longer).is_none(), "the site, not a longer shortcut");
        assert!(!is_app("Gmail", "Settings", r"C:\x\SystemSettings.exe"));
        // Store apps: by their window's title or program.
        assert!(is_app(
            "Camera",
            "Camera",
            r"C:\Program Files\WindowsApps\x\WindowsCamera.exe"
        ));
        assert!(is_app("Clock", "Clock", r"C:\Program Files\WindowsApps\x\Time.exe"));
        assert!(is_app("Photos", "Photos", r"C:\Program Files\WindowsApps\x\Photos.exe"));
        // A shortcut of that name (an installed web app) still comes first.
        let found = vec![("YouTube".to_string(), std::path::PathBuf::from(r"C:\s\YouTube.lnk"))];
        assert!(best("YouTube", &found).is_some());
        assert!(valid_name("WhatsApp Web"));
    }
}
