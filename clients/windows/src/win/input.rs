//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::time::{Duration, Instant};

use kaarya_client_core::backend::Input;
use kaarya_client_core::plan::{Held, PlannedEvent};
use kaarya_client_core::privacy::TargetBinding;
use kaarya_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, GUITHREADINFO,
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsZoomed, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowPos, ShowWindow, WindowFromPoint,
};

use super::probe;
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::launch;
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's window that a background click at `screen` goes to: the
/// window there on screen when it is the target's; otherwise (another app's
/// window covers that spot) the target's own topmost window holding the
/// point, then its deepest visible, enabled child there. Always one of the
/// target's windows, or an error.
fn target_window_at(screen: POINT, target: TargetBinding) -> Result<HWND, String> {
    // SAFETY: plain query.
    let on_screen = unsafe { WindowFromPoint(screen) };
    if owned_by(on_screen, target) {
        return Ok(on_screen);
    }
    let order = winlist::paint_order(&probe::windows(), target);
    let top = winlist::topmost_at(&order, screen.x as f64, screen.y as f64).ok_or("off_target_window")?;
    let mut h = probe::hwnd(top);
    for _ in 0..32 {
        let mut p = screen;
        // SAFETY: plain queries on a window of the target; the depth is bounded.
        let child = unsafe {
            let _ = ScreenToClient(h, &mut p);
            ChildWindowFromPointEx(h, p, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT)
        };
        if child.0.is_null() || child == h {
            break;
        }
        h = child;
    }
    if owned_by(h, target) {
        Ok(h)
    } else {
        Err("off_target_window".into())
    }
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // The target's window there, even if another app's window covers it.
                let h = target_window_at(screen, target)?;
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                let h = target_window_at(screen, target)?;
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// Lets go of every modifier and mouse button that is down, with tagged
/// key-up and button-up records. For the watchdog: it ends the process
/// while the session (which knows what it holds) is not answering.
pub fn let_go_stuck() {
    // SAFETY: GetAsyncKeyState only reads key state.
    let ups = keys::stuck_ups(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0);
    if !ups.is_empty() {
        send(&ups);
    }
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        // On the whole screen the pointer travels to where it acts, so a
        // person can follow it. Private mode keeps it on the bound app as planned.
        // KAARYA_NO_GLIDE (any value) turns the travel off.
        let glided;
        let events = match (target, super::pointer()) {
            (None, Some(from)) if std::env::var_os("KAARYA_NO_GLIDE").is_none() => {
                glided = keys::glide(events, from);
                &glided[..]
            }
            _ => events,
        };
        let (screen, layout) = screen_and_layout();
        keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut send,
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
        )?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }
    fn pointer(&self) -> Option<(f64, f64)> {
        super::pointer()
    }
    fn open(&mut self, name: &str) -> Result<&'static str, String> {
        if !launch::valid_name(name) {
            return Err(launch::NOT_FOUND.into());
        }
        // `open "snap top right"` places the front window; it starts nothing.
        if let Some(place) = launch::snap(name) {
            return place_front(place?);
        }
        // `open "volume 50"` sets the speakers; it starts nothing either.
        if let Some(percent) = launch::volume(name) {
            return set_volume(percent?);
        }
        // `open "window moon night drive"` brings an open window forward by its title.
        if let Some(want) = launch::window_words(name) {
            return front_window_with(&want?);
        }
        // A browser that is running comes forward; it is not started again
        // (that would open a second window next to the one in use).
        if launch::reuses_window(name)
            && let Some(h) = app_window(name)
        {
            // SAFETY: a plain read.
            let before = unsafe { GetForegroundWindow() };
            let known: Vec<isize> = probe::raw_windows().iter().map(|w| w.hwnd).collect();
            bring_front(h);
            return front_after_open(name, before, &known);
        }
        let program_data = std::env::var("ProgramData").ok();
        let app_data = std::env::var("APPDATA").ok();
        let dirs = launch::start_menu_dirs(program_data.as_deref(), app_data.as_deref());
        let all = launch::shortcuts(&dirs);
        // The Start menu shortcut with that name, else a system app's fixed
        // name, else the name itself (Windows resolves the ones it knows).
        let what = match (launch::settings_page(name), launch::best(name, &all)) {
            // A Settings page by its name ("Display settings"), before any shortcut.
            (Some(page), _) => page.to_string(),
            (None, Some(path)) => path.to_string_lossy().into_owned(),
            // Store apps and system tools (Calculator, Settings) by their fixed names.
            (None, None) => launch::alias(name).unwrap_or(name.trim()).to_string(),
        };
        // SAFETY: a plain read.
        let before = unsafe { GetForegroundWindow() };
        let known: Vec<isize> = probe::raw_windows().iter().map(|w| w.hwnd).collect();
        shell_open(&what)?;
        // Started is not enough: the lines after `open` type into whatever
        // window is in front, so the open is done only when the app is.
        front_after_open(name, before, &known)
    }

    fn windows(&self) -> Vec<String> {
        app_windows()
            .into_iter()
            .filter(|(_, s, _)| !s.title.trim().is_empty())
            .take(launch::WINDOW_LIST)
            .map(|(_, s, minimized)| launch::window_label(&s.title, &s.image, minimized))
            .collect()
    }

    fn front(&self) -> Option<String> {
        // SAFETY: a plain read.
        let h = unsafe { GetForegroundWindow() };
        let s = seen(h)?;
        let label = launch::front_label(&s.title, &s.image);
        // A window that covers its whole screen hides its own title bar, and
        // a browser's tabs and address bar with it: the planner must know.
        let (mut rect, mut info) = (
            RECT::default(),
            MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            },
        );
        // SAFETY: valid out pointers; a stale handle fails and reads as not full screen.
        let covers = !launch::is_shell(&s.image, &s.class)
            && unsafe {
                GetWindowRect(h, &mut rect).is_ok()
                    && GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
            }
            && launch::full_screen(
                [rect.left, rect.top, rect.right, rect.bottom],
                [
                    info.rcMonitor.left,
                    info.rcMonitor.top,
                    info.rcMonitor.right,
                    info.rcMonitor.bottom,
                ],
            );
        Some(if covers {
            format!("{label} [full screen]")
        } else {
            label
        })
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, layout) = screen_and_layout();
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}

/// `open "volume N"`: the default speakers to N percent, unmuted when N > 0.
fn set_volume(percent: u8) -> Result<&'static str, String> {
    let err = |what: &'static str| move |e: windows::core::Error| format!("{}: {what}: {e}", launch::VOLUME_FAILED);
    // SAFETY: plain COM calls on interfaces this function owns (COM is
    // initialized by `win::init`); a null event context is allowed.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err("device list"))?;
        let device = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(err("no default playback device"))?;
        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).map_err(err("volume control"))?;
        volume
            .SetMasterVolumeLevelScalar(f32::from(percent.min(100)) / 100.0, std::ptr::null())
            .map_err(err("set"))?;
        if percent > 0 {
            let _ = volume.SetMute(false, std::ptr::null());
        }
    }
    Ok("noop")
}

/// `open "snap ..."`: put the front window in a half or a quarter of its
/// screen (the area without the taskbar), or maximize it. Moves only the
/// window that has the keyboard, and never one of Windows' own surfaces.
fn place_front(slot: launch::Slot) -> Result<&'static str, String> {
    // SAFETY: a plain read.
    let h = unsafe { GetForegroundWindow() };
    let app = seen(h).filter(|s| !s.ours && !launch::is_shell(&s.image, &s.class));
    if app.is_none() {
        return Err(format!(
            "{}: no app window is in front to place; open or click the app first",
            launch::SNAP_FAILED
        ));
    }
    // SAFETY: window calls on the handle just read; a stale one fails harmlessly.
    unsafe {
        if slot == launch::Slot::Max || slot == launch::Slot::Min {
            let show = if slot == launch::Slot::Max {
                SW_MAXIMIZE
            } else {
                SW_MINIMIZE
            };
            let _ = ShowWindow(h, show);
            return Ok("noop");
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
            return Err(format!("{}: the screen size could not be read", launch::SNAP_FAILED));
        }
        let work = info.rcWork;
        let [x, y, w, height] = launch::slot_rect(slot, [work.left, work.top, work.right, work.bottom]);
        // A maximized or minimized window ignores a new size: restore it first.
        if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        SetWindowPos(h, None, x, y, w, height, SWP_NOZORDER | SWP_NOACTIVATE)
            .map_err(|e| format!("{}: Windows refused to move that window ({e})", launch::SNAP_FAILED))?;
    }
    Ok("noop")
}

fn wide(n: i32, buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..(n.max(0) as usize).min(buf.len())])
}

/// A top-level window as `launch` looks at it: its title, its program (a
/// Store app's own, not the frame host that draws it) and its class.
fn seen(h: HWND) -> Option<launch::Seen> {
    if h.0.is_null() {
        return None;
    }
    let (mut title, mut class) = ([0u16; 256], [0u16; 128]);
    // SAFETY: valid out buffers; a stale handle yields empty strings.
    let (t, c) = unsafe { (GetWindowTextW(h, &mut title), GetClassNameW(h, &mut class)) };
    let (pid, _) = probe::owner_of(h);
    Some(launch::Seen {
        hwnd: h.0 as isize,
        title: wide(t, &title),
        image: probe::image_path(pid).unwrap_or_default(),
        class: wide(c, &class),
        ours: probe::pid_of(h) == std::process::id(),
        new: false,
    })
}

/// The app windows, top first, shown or minimized, each with whether it is
/// minimized: never this client's own windows or the shell's.
fn app_windows() -> Vec<(HWND, launch::Seen, bool)> {
    probe::raw_windows()
        .into_iter()
        .filter(|w| {
            let sized = w.bounds[2] > w.bounds[0] && w.bounds[3] > w.bounds[1];
            w.visible && !w.cloaked && !w.tool && (w.iconic || sized)
        })
        .filter_map(|w| {
            let h = probe::hwnd(w.hwnd);
            let s = seen(h)?;
            (!s.ours && !launch::is_shell(&s.image, &s.class)).then_some((h, s, w.iconic))
        })
        .collect()
}

/// The topmost window of the app `name`, shown or minimized.
fn app_window(name: &str) -> Option<HWND> {
    app_windows()
        .into_iter()
        .find(|(_, s, _)| launch::is_app(name, &s.title, &s.image))
        .map(|(h, _, _)| h)
}

/// `open "window WORDS"`: the topmost open window with those words in its
/// title or program name comes to the front. Nothing is started.
fn front_window_with(want: &[String]) -> Result<&'static str, String> {
    let Some((h, s, _)) = app_windows()
        .into_iter()
        .find(|(_, s, _)| launch::window_has(want, &s.title, &s.image))
    else {
        return Err(format!(
            "{}: no open window has those words in its title",
            launch::NOT_FOUND
        ));
    };
    for _ in 0..3 {
        bring_front(h);
        std::thread::sleep(Duration::from_millis(150));
        // SAFETY: a plain read.
        if unsafe { GetForegroundWindow() } == h {
            return Ok("noop");
        }
    }
    Err(format!(
        "{}: the window {:?} did not come to the front",
        launch::NOT_FRONT,
        launch::front_label(&s.title, &s.image)
    ))
}

/// Bring a window in front and give it the keyboard. Windows refuses this
/// to a program that does not have the keyboard itself, so this thread
/// first shares the input state of the one that has it; if that is refused
/// too, two taps of Alt (tagged as the agent's; the second closes a menu
/// the first may have opened) make Windows allow it.
fn bring_front(h: HWND) {
    // SAFETY: window calls on a handle that was just listed; a stale one
    // fails harmlessly. The thread attachment is undone before returning.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let me = GetCurrentThreadId();
        let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let attached = front != 0 && front != me && AttachThreadInput(me, front, true).as_bool();
        let _ = BringWindowToTop(h);
        let done = SetForegroundWindow(h).as_bool();
        if attached {
            let _ = AttachThreadInput(me, front, false);
        }
        if !done {
            const ALT: u16 = 0x12;
            let down = Record::Key {
                vk: ALT,
                scan: 0,
                flags: 0,
            };
            let up = Record::Key {
                vk: ALT,
                scan: 0,
                flags: 0x0002,
            };
            send(&[down.clone(), up.clone(), down, up]);
            // The caller looks at the front window again either way.
            let _ = SetForegroundWindow(h);
        }
    }
}

/// Wait until the app `open` started is the front window (`known`: the
/// windows that were open before it), bringing it forward when Windows left
/// it behind. Err [`launch::NOT_FRONT`] when it
/// never gets there: the session then runs nothing else from that batch.
fn front_after_open(name: &str, before: HWND, known: &[isize]) -> Result<&'static str, String> {
    let mut wait = launch::FrontWait::new(name, before.0 as isize);
    let start = Instant::now();
    loop {
        // SAFETY: a plain read.
        let front = seen(unsafe { GetForegroundWindow() }).map(|mut f| {
            f.new = !known.contains(&f.hwnd);
            f
        });
        match wait.look(start.elapsed(), front.as_ref()) {
            launch::Step::Front => return Ok("noop"),
            launch::Step::GiveUp => {
                let now = front
                    .map(|f| launch::front_label(&f.title, &f.image))
                    .unwrap_or_default();
                return Err(format!("{}: the front window is still {now:?}", launch::NOT_FRONT));
            }
            launch::Step::Nudge => {
                if let Some(h) = app_window(name) {
                    bring_front(h);
                }
            }
            launch::Step::Wait => {}
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// Start a shortcut or a registered app name, as the Start menu would. The
/// shell wants a single-threaded apartment, so it runs on its own thread.
/// It never shows Windows' own error box ("Windows cannot find ..."), and
/// the session waits at most OPEN_WAIT for it: an app that asks for
/// administrator rights waits for the user's answer to Windows' prompt, and
/// the session must not wait with it.
fn shell_open(what: &str) -> Result<&'static str, String> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR, w};
    const OPEN_WAIT: Duration = Duration::from_secs(8);
    if what.is_empty() {
        return Err(launch::NOT_FOUND.into());
    }
    // Null-terminated: lpFile points into it for the whole call.
    let what = HSTRING::from(what);
    let (done, started) = std::sync::mpsc::channel::<bool>();
    let spawned = std::thread::Builder::new()
        .name("kaarya-shell-open".into())
        .spawn(move || {
            // SAFETY: COM for this thread only, released before it ends; the
            // call starts what the user's own Start menu or Run box would.
            // `what` outlives the call; the struct is fully initialized.
            let ok = unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let mut info = SHELLEXECUTEINFOW {
                    cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
                    lpVerb: w!("open"),
                    lpFile: PCWSTR(what.as_ptr()),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                let ok = ShellExecuteExW(&mut info).is_ok();
                if com.is_ok() {
                    CoUninitialize();
                }
                ok
            };
            let _ = done.send(ok);
        });
    if spawned.is_err() {
        return Err(launch::NOT_FOUND.into());
    }
    match started.recv_timeout(OPEN_WAIT) {
        Ok(true) => Ok("noop"),
        Ok(false) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(launch::NOT_FOUND.into()),
        // Still inside the shell: Windows is asking the user something (most
        // often an administrator prompt). The next screenshot shows it.
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            eprintln!("open: Windows is still asking the user about it; not waiting");
            Ok("noop")
        }
    }
}
