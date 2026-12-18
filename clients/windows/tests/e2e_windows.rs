//! End to end on a real Windows desktop (the windows-latest runner): the real
//! backends against the Win32 fixture app and the real brain with a scripted
//! fake model. Private mode, background mode: the client reads the fixture's
//! UI Automation tree, the scripted planner types into the Name field and
//! presses the button by element number, and the fixture reports the press.
//! Also: a full-screen frame, the hooks seeing Esc twice, and drive mode's
//! safety on the real desktop (takeover and Esc twice mid-batch, release on exit).
//!
//! These inject input and capture the screen, so they only run when
//! KAARYA_WINDOWS_E2E=1 (CI sets it) and KAARYA_PYTHON points at a Python
//! with the brain installed. Elsewhere they return at once.
#![cfg(windows)]

use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use kaarya_client_core::backend::{Accessibility, AxAction, Capture, Frame};
use kaarya_client_core::privacy::{self, AxNode, CapturePlan, CaptureScope, TargetBinding, WindowInfo};
use kaarya_client_core::protocol::{
    AxElement, BrainEvent, Commands, DisplayInfo, Mode, SessionCreated, WireCommand, encode,
};
use kaarya_client_core::safety::{Decision, InputArbiter};
use kaarya_client_core::transport::{Incoming, MemTransport, Transport, WsTransport, mem_pair};
use kaarya_client_core::{Client, ClientConfig};
use kaarya_windows::{CLIENT_NAME, win};

const SECRET: &str = "fixture-secret-7f3a";

fn enabled() -> bool {
    if std::env::var("KAARYA_WINDOWS_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set KAARYA_WINDOWS_E2E=1 on a Windows desktop you can give to the test");
        return false;
    }
    true
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lines(child: &mut Child) -> Receiver<String> {
    let (tx, rx) = channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The real brain with the scripted fake model, reading its replies from `script`.
fn brain(script: &PathBuf) -> Option<(Proc, String)> {
    let Ok(python) = std::env::var("KAARYA_PYTHON") else {
        eprintln!("skipped: set KAARYA_PYTHON to a Python with the brain installed");
        return None;
    };
    let root = repo();
    let data = root.join(".scratch").join("fake-brain-windows");
    std::fs::create_dir_all(&data).unwrap();
    let mut child = Command::new(python)
        .arg(root.join("clients").join("scripts").join("fake_brain.py"))
        .args(["--provider", "fake:scripted", "--data-dir"])
        .arg(&data)
        .current_dir(&root)
        .env("KAARYA_FAKE_SCRIPT_FILE", script)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the fake brain");
    let rx = lines(&mut child);
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("fake brain printed no port");
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake brain said {line:?}"))
        .to_string();
    Some((Proc(child), format!("ws://127.0.0.1:{port}/v1/session")))
}

struct Fixture {
    _proc: Proc,
    pid: u32,
    out: Receiver<String>,
}

fn fixture() -> Fixture {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kaarya-fixture"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the fixture");
    let out = lines(&mut child);
    let ready = out.recv_timeout(Duration::from_secs(10)).expect("fixture not ready");
    let pid = ready
        .strip_prefix("ready pid=")
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("{ready:?}"));
    Fixture {
        _proc: Proc(child),
        pid,
        out,
    }
}

/// Records every tree the real backend returns.
struct RecordingAx {
    inner: Box<dyn Accessibility>,
    trees: Rc<RefCell<Vec<Vec<AxNode>>>>,
    reads: Rc<RefCell<Vec<TargetBinding>>>,
}

impl Accessibility for RecordingAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        let t = self.inner.tree(target, region, frame)?;
        self.trees.borrow_mut().push(t.clone());
        Ok(t)
    }
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        self.inner.act(target, element, action)
    }
}

/// Owner, width and height of one captured frame.
type FrameRecord = (Option<TargetBinding>, u32, u32);

/// Records the owner and size of every frame.
struct RecordingCapture {
    inner: Box<dyn Capture>,
    frames: Rc<RefCell<Vec<FrameRecord>>>,
}

impl Capture for RecordingCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.inner.displays()
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.inner.display_bounds(display)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.inner.windows()
    }
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let f = self.inner.grab(display, plan)?;
        assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8], "a JPEG");
        self.frames.borrow_mut().push((f.owner, f.width, f.height));
        Ok(f)
    }
}

fn values(nodes: &[AxNode], out: &mut Vec<String>) {
    for n in nodes {
        out.extend(n.value.clone());
        out.extend(n.title.clone());
        out.extend(n.label.clone());
        values(&n.children, out);
    }
}

#[test]
fn private_background_session_types_and_presses_through_ui_automation() {
    if !enabled() {
        return;
    }
    let script = repo().join(".scratch").join("windows-e2e-script.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "done \"nothing yet\"\n").unwrap();
    let Some((_brain, url)) = brain(&script) else { return };
    win::init().unwrap();
    let fx = fixture();

    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("kaarya-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);

    let mut b = win::backends(Some(target)).unwrap();
    let trees = Rc::new(RefCell::new(Vec::new()));
    let reads = Rc::new(RefCell::new(Vec::new()));
    let frames = Rc::new(RefCell::new(Vec::new()));
    b.ax = Box::new(RecordingAx {
        inner: b.ax,
        trees: trees.clone(),
        reads: reads.clone(),
    });
    b.capture = Box::new(RecordingCapture {
        inner: b.capture,
        frames: frames.clone(),
    });

    let mut cfg = ClientConfig::new(CLIENT_NAME);
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "kaarya-fixture".into(),
    };
    assert_eq!(cfg.platform.as_deref(), Some("windows"));
    let t = WsTransport::connect(&url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(cfg, t, b);
    c.start(Duration::from_secs(10)).unwrap();
    assert!(c.capture_once().unwrap(), "first Private-mode frame: {:?}", c.log);

    // Number the elements exactly as the client did, then script the planner.
    let (owner, w, h) = *frames.borrow().last().unwrap();
    assert_eq!(owner, Some(target), "Private-mode frames come from the target only");
    let tree = trees.borrow().last().unwrap().clone();
    let (table, _) = privacy::element_table(&tree, target, [w, h]);
    let field = table
        .iter()
        .find(|e| e.role == "field")
        .unwrap_or_else(|| panic!("no field in {table:?}"));
    let button = table
        .iter()
        .find(|e| e.title.as_deref() == Some("Press me"))
        .unwrap_or_else(|| panic!("no button in {table:?}"));
    assert_eq!(
        table.iter().filter(|e| e.role == "field").count(),
        1,
        "the password field is never listed: {table:?}"
    );
    std::fs::write(
        &script,
        format!(
            "type #{} \"hello from kaarya\"\npress #{}\ndone \"typed and pressed\"\n",
            field.n.unwrap(),
            button.n.unwrap()
        ),
    )
    .unwrap();

    c.send_text("fill in the name and press the button").unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut last = Instant::now();
    loop {
        assert!(
            Instant::now() < deadline,
            "task did not finish: {:?} {:?}",
            c.results,
            c.log
        );
        if let Some(BrainEvent::TaskUpdated(t)) = c.pump(Duration::from_millis(100)).unwrap()
            && t.state == "done"
        {
            break;
        }
        if last.elapsed() > Duration::from_millis(500) {
            c.capture_once().unwrap();
            last = Instant::now();
        }
    }
    let via: Vec<String> = c
        .results
        .iter()
        .map(|r| r.observed.as_ref().map(|o| o["via"].to_string()).unwrap_or_default())
        .collect();
    assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
    assert!(via.iter().any(|v| v.contains("ax-value")), "{via:?}");
    assert!(via.iter().any(|v| v.contains("ax-press")), "{via:?}");
    let pressed = fx
        .out
        .recv_timeout(Duration::from_secs(5))
        .expect("the fixture saw no press");
    assert_eq!(pressed, "pressed name=hello from kaarya");

    // Privacy: the secret never left the client, nothing else was read.
    let mut seen = Vec::new();
    for t in trees.borrow().iter() {
        values(t, &mut seen);
    }
    assert!(
        !seen.iter().any(|v| v.contains(SECRET)),
        "the password field was read: {seen:?}"
    );
    assert!(reads.borrow().iter().all(|r| *r == target));
    assert!(frames.borrow().iter().all(|(o, _, _)| *o == Some(target)));
}

#[test]
fn full_screen_capture_sends_the_primary_display() {
    if !enabled() {
        return;
    }
    // Each step is logged first, so a crash in native code names its call.
    eprintln!("capture e2e: backends");
    win::init().unwrap();
    let mut b = win::backends(None).unwrap();
    let bounds = b.capture.display_bounds(1).unwrap();
    eprintln!("capture e2e: display 1 is {bounds:?}, grabbing");
    let plan = privacy::plan_capture(&CaptureScope::FullScreen { display: 1 }, bounds, &[]).unwrap();
    let f = b.capture.grab(1, &plan).unwrap();
    eprintln!("capture e2e: frame {}x{}", f.width, f.height);
    assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8]);
    assert_eq!(f.owner, None);
    assert!(f.width as f64 <= bounds[2] && f.width.max(f.height) <= kaarya_windows::frame::MAX_EDGE && f.height > 0);
}

#[test]
fn the_hooks_see_the_users_escape_twice_and_ignore_the_agents() {
    if !enabled() {
        return;
    }
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_ESCAPE,
    };
    let monitor = win::monitor::Monitor::start().unwrap();
    let esc = |extra: usize| {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: extra,
                },
            },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        // SAFETY: two initialized keyboard records.
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(50));
    };
    // The agent's own Esc (tagged) twice: ignored.
    esc(kaarya_windows::keys::EXTRA_INFO);
    esc(kaarya_windows::keys::EXTRA_INFO);
    std::thread::sleep(Duration::from_millis(200));
    let mut a = InputArbiter::new();
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(!decisions.is_empty(), "the hooks saw nothing");
    assert!(decisions.iter().all(|d| *d == Decision::Ignore), "{decisions:?}");
    // The same keys untagged (as if the user pressed them): Esc twice stops everything.
    esc(0);
    esc(0);
    std::thread::sleep(Duration::from_millis(200));
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(decisions.contains(&Decision::KillAll), "{decisions:?}");
}

/// The real input backend directly on the runner's desktop (the session
/// level is in the drive_session tests below).
#[test]
fn drive_holds_are_tracked_released_and_kept_on_the_target() {
    if !enabled() {
        return;
    }
    use kaarya_client_core::plan::PlannedEvent;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    win::init().unwrap();
    let fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("kaarya-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);
    let mut b = win::backends(Some(target)).unwrap();
    // SAFETY: reads key state only.
    let lshift_down = || unsafe { GetAsyncKeyState(0xA0) } < 0;

    // Full screen drive: hold shift, then a second post is not blocked by
    // the agent's own shift (the modifier guard leaves it out).
    let hold = [PlannedEvent::KeyDown { key: "shift".into() }];
    assert_eq!(b.input.post(&hold, Mode::Drive, None).unwrap(), "hid-events");
    assert!(lshift_down());
    assert_eq!(b.input.held(), ["shift"]);
    assert!(
        b.input
            .post(&[PlannedEvent::Sleep { ms: 1 }], Mode::Drive, None)
            .is_ok(),
        "own hold is not the user's"
    );
    // Esc twice, takeover and exit all go through release_all.
    assert_eq!(b.input.release_all().unwrap(), ["shift"]);
    assert!(!lshift_down(), "shift is up again");
    assert!(b.input.held().is_empty());

    // Private mode drive: a point far outside the fixture's window is refused
    // before anything is sent (the fixture sits at 120,120, 440x200).
    let away = [
        PlannedEvent::MouseMove { x: 5.0, y: 5.0 },
        PlannedEvent::MouseDown {
            button: kaarya_client_core::lines::Button::Left,
        },
    ];
    assert!(
        b.input
            .post(&away, Mode::Drive, Some(target))
            .unwrap_err()
            .contains("off_target_window")
    );
    assert!(b.input.held().is_empty(), "nothing went down");
}

// ------------------------------------------------------------ drive sessions
//
// A whole client session in drive mode on the real desktop: real SendInput,
// real low-level hooks, and a stand-in brain in memory sending the batches
// (the real brain never lets a scripted model drive). Only harmless input:
// the agent holds Shift; the "user" moves the mouse one pixel and back, or
// presses Esc twice (the Esc goes to the window in front, this test's
// console). Even a line that slipped past a takeover would only press and
// release Ctrl.

fn lshift_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: reads key state only.
    let state = unsafe { GetAsyncKeyState(0xA0) };
    state < 0
}

/// Every text message the client sent so far.
fn sent(brain: &mut MemTransport) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(m) = brain.recv(Duration::from_millis(50)).unwrap() {
        if let Incoming::Text(t) = m {
            out.push(t);
        }
    }
    out
}

fn drive_client() -> (Client<MemTransport>, MemTransport) {
    win::init().unwrap();
    let (client_end, mut brain) = mem_pair();
    let created = SessionCreated {
        session: "s_drive".into(),
        brain: "stand-in".into(),
        provider: None,
        decider: None,
    };
    brain
        .send_text(encode("session.created", None, 0.0, 1, &created))
        .unwrap();
    let mut cfg = ClientConfig::new(CLIENT_NAME);
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let monitor = win::monitor::Monitor::start().unwrap();
    let mut c = Client::new(cfg, client_end, win::backends(None).unwrap());
    c.set_user_monitor(Box::new(move || monitor.drain()));
    c.start(Duration::from_secs(5)).unwrap();
    assert!(c.capture_once().unwrap(), "{:?}", c.log);
    let hello = sent(&mut brain).join("\n");
    assert!(hello.contains(r#""drive_consent":true"#), "{hello}");
    (c, brain)
}

fn batch(brain: &mut MemTransport, lines: &[&str]) {
    let cmds = lines
        .iter()
        .enumerate()
        .map(|(i, line)| WireCommand {
            cmd_id: format!("c{}", i + 1),
            line: line.to_string(),
            seq: None,
            frame_seq: Some(1),
            mode: Some(Mode::Drive),
            target: None,
            element: None,
        })
        .collect();
    brain
        .send_text(encode("computer.commands", Some("s_drive"), 0.0, 2, &Commands { cmds }))
        .unwrap();
}

/// Untagged input after `ms`, as the user's own: one-pixel moves (three
/// within 250 ms take over) or Esc twice.
fn user_after(ms: u64, escape: bool) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
            MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput, VK_ESCAPE,
        };
        std::thread::sleep(Duration::from_millis(ms));
        let send = |inputs: &[INPUT]| {
            // SAFETY: initialized input records.
            unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        };
        if escape {
            for _ in 0..2 {
                let key = |flags| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_ESCAPE,
                            wScan: 0,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)]);
                std::thread::sleep(Duration::from_millis(60));
            }
        } else {
            for dx in [1, -1, 1, -1] {
                send(&[INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx,
                            dy: 0,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_MOVE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }]);
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    })
}

#[test]
fn drive_session_user_takeover_cancels_the_batch_and_lets_go_of_shift() {
    if !enabled() {
        return;
    }
    // `wait` lines are the brain's (the client acks them at once), so the
    // user's input is made to land between batches: the agent holds Shift,
    // the user moves the mouse, then commands arrive.
    let (mut c, mut brain) = drive_client();

    // 1. Between batches: holding a key makes the agent busy, so the user's
    //    moves take over and Shift is let go.
    batch(&mut brain, &["hold shift"]);
    c.pump(Duration::from_secs(2)).unwrap();
    assert!(c.results[0].ok && lshift_down(), "{:?}", c.results);
    user_after(0, false).join().unwrap();
    std::thread::sleep(Duration::from_millis(300)); // the hook thread queues them
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert!(!lshift_down(), "shift is up again");
    let out = sent(&mut brain).join("\n");
    assert!(
        out.contains(r#""scope":"user-input""#) && out.contains(r#""released":["shift"]"#),
        "{out}"
    );

    // 2. A batch arriving after the user moved: not one of its lines runs.
    batch(&mut brain, &["hold shift"]);
    c.pump(Duration::from_secs(2)).unwrap();
    assert!(lshift_down());
    sent(&mut brain);
    user_after(0, false).join().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    batch(&mut brain, &["hold control", "release all"]);
    c.pump(Duration::from_secs(2)).unwrap();
    let out = sent(&mut brain).join("\n");
    assert!(
        out.contains(r#""scope":"user-input""#) && out.contains(r#""cmd_ids":["c1","c2"]"#),
        "{out}"
    );
    assert!(out.contains(r#""released":["shift"]"#), "{out}");
    let last: Vec<_> = c.results.iter().rev().take(2).collect();
    for r in &last {
        assert_eq!(
            r.error.as_deref(),
            Some("bad_command: interrupted by the user"),
            "{:?}",
            c.results
        );
    }
    assert!(!lshift_down(), "shift is up again");
    assert!(!c.stopped(), "a takeover is not a stop");

    // 3. Nothing held, nothing in flight: the user's own moves change nothing.
    sent(&mut brain);
    user_after(0, false).join().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn drive_session_escape_twice_stops_everything_and_lets_go() {
    if !enabled() {
        return;
    }
    let (mut c, mut brain) = drive_client();
    batch(&mut brain, &["hold shift"]);
    c.pump(Duration::from_secs(2)).unwrap();
    assert!(lshift_down());
    sent(&mut brain);
    user_after(0, true).join().unwrap(); // Esc twice
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
    assert!(!lshift_down(), "shift is up again");
    let out = sent(&mut brain).join("\n");
    assert!(
        out.contains(r#""scope":"escape""#) && out.contains(r#""released":["shift"]"#),
        "{out}"
    );
    // Every later batch is refused, and nothing is held.
    batch(&mut brain, &["hold shift"]);
    c.pump(Duration::from_secs(1)).unwrap();
    assert_eq!(
        c.results.last().unwrap().error.as_deref(),
        Some("bad_command: stopped by the user")
    );
    assert!(!lshift_down());
}

#[test]
fn drive_session_exit_lets_go_of_what_the_agent_holds() {
    if !enabled() {
        return;
    }
    let (mut c, mut brain) = drive_client();
    batch(&mut brain, &["hold shift"]);
    c.pump(Duration::from_secs(2)).unwrap();
    assert!(c.results[0].ok, "{:?}", c.results);
    assert!(lshift_down(), "the agent holds shift");
    drop(c); // exit, an error or a panic
    assert!(!lshift_down(), "shift is up after the client is gone");
}

// ------------------------------------------------------------------ overlay

/// The colour of the screen pixel at a point (what the user, or a capture, sees).
/// The process ids of every running Character Map, from `tasklist`.
fn charmap_pids() -> Vec<u32> {
    let listed = Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq charmap.exe", "/FO", "CSV", "/NH"])
        .output();
    let Ok(listed) = listed else {
        return Vec::new();
    };
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|l| {
            let mut cols = l.split(',').map(|c| c.trim().trim_matches('"'));
            let image = cols.next()?;
            let pid: u32 = cols.next()?.parse().ok()?;
            image.eq_ignore_ascii_case("charmap.exe").then_some(pid)
        })
        .collect()
}

/// Seen on a real PC: `open "Brave"` came back ok while another window kept
/// the keyboard, and the address typed next was sent as a chat message in
/// that window. `open` may say ok only when the app it started is the front
/// window; an app left behind is the error the session stops the batch on.
#[test]
fn open_is_done_only_when_the_app_is_the_front_window() {
    if !enabled() {
        return;
    }
    win::init().unwrap();
    let before = charmap_pids();
    // Another program's window is on screen and may have the keyboard.
    let _fx = fixture();
    std::thread::sleep(Duration::from_millis(500));
    let mut b = win::backends(None).unwrap();
    let opened = b.input.open("Character Map");
    let front = b.input.front().unwrap_or_default();
    // Close only the Character Map this test started.
    for pid in charmap_pids().into_iter().filter(|p| !before.contains(p)) {
        let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
    }
    match opened {
        Ok(_) => assert!(
            front.to_lowercase().contains("charmap"),
            "open said ok, but the front window is {front:?}"
        ),
        Err(e) if e == "open_not_found" => eprintln!("skipped: this Windows has no Character Map"),
        Err(e) => assert!(e.starts_with("open_not_front"), "{e}"),
    }
}

fn screen_pixel(x: i32, y: i32) -> u32 {
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    // SAFETY: reads one pixel of the screen DC, released right after.
    unsafe {
        let dc = GetDC(None);
        let c = GetPixel(dc, x, y).0;
        ReleaseDC(None, dc);
        c
    }
}

#[test]
fn the_overlay_draws_on_the_screen_and_stays_out_of_captures() {
    if !enabled() {
        return;
    }
    use kaarya_client_core::overlay::{self, ACCENT, Map, Scene};
    use std::sync::{Arc, Mutex};
    win::init().unwrap();
    let b = win::backends(None).unwrap();
    let bounds = b.capture.display_bounds(1).unwrap();
    let map = Map {
        region: bounds,
        frame: [bounds[2] as u32, bounds[3] as u32],
    };
    let accent = ACCENT.0 as u32 | (ACCENT.1 as u32) << 8 | (ACCENT.2 as u32) << 16;
    let scene_with_pointer = || {
        let scene = Arc::new(Mutex::new(Scene::default()));
        let line = overlay::parse("point 300 300 \"Kaarya overlay test\"")
            .unwrap()
            .unwrap();
        scene.lock().unwrap().apply(&line, map, None, Instant::now()).unwrap();
        scene
    };
    // Left visible to captures: the pointer's disc is on the screen where the line put it.
    let shown = win::overlay::Overlay::start(scene_with_pointer(), true).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        screen_pixel(300, 300),
        accent,
        "the overlay drew the pointer at 300,300"
    );
    drop(shown);
    std::thread::sleep(Duration::from_millis(400));
    assert_ne!(screen_pixel(300, 300), accent, "gone with the overlay");
    // As sessions run it: on the user's screen, but not in any capture.
    let hidden = win::overlay::Overlay::start(scene_with_pointer(), false).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    if hidden.excluded {
        assert_ne!(screen_pixel(300, 300), accent, "captures never show the overlay");
    }
    // A second overlay in one process is refused; after the first ends, one starts again.
    assert!(win::overlay::Overlay::start(scene_with_pointer(), false).is_err());
    drop(hidden);
}
