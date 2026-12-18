//! The command line both client binaries share.
//!
//! ```text
//! kaarya-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--seconds N]
//!                  [--voice]
//! ```
//!
//! `--voice` replaces `--text`: push to talk (hold the talk keys, speak,
//! release) until Esc twice; `--seconds` is then the time each spoken task gets.
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation.

use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::fakes;
use crate::privacy::{CaptureScope, TargetBinding};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::session::{Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Push to talk instead of one typed request ([`crate::voice`]).
    pub voice: bool,
    /// Live mode (`--live`): always listening, one realtime model ([`crate::live`]).
    pub live: bool,
    /// Read replies aloud (`--speak`), on a client that can.
    pub speak: bool,
    /// Drive mode was allowed by the person at the computer, through the
    /// binary's own consent step. Never a command-line flag: a client
    /// without a consent step leaves it false and drive is refused.
    pub drive_consent: bool,
}

/// The refusal for drive mode without the person's consent.
pub const DRIVE_NEEDS_CONSENT: &str =
    "drive mode needs the consent of the person at this computer, which this client did not get";

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        voice: false,
        live: false,
        speak: false,
        drive_consent: false,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--voice" => a.voice = true,
            "--speak" => a.speak = true,
            "--live" => a.live = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // Drive parses, but a session starts in drive only with `drive_consent`,
    // which a binary sets after its own consent step (the Windows client asks
    // in the console; see run_with_output). The drive fixes from the #55
    // review run on a real Windows desktop in clients/windows/tests/e2e_windows.rs:
    // held keys left out of the modifier guard and released, takeover and Esc
    // twice firing while a batch runs, release on exit, points refused
    // outside the target in Private mode.
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    if a.voice && a.text.is_some() {
        return Err("--voice and --text do not go together: speak the request instead".into());
    }
    if a.live && (a.voice || a.text.is_some()) {
        return Err("--live is its own mode: it goes with neither --voice nor --text".into());
    }
    if a.voice && a.seconds == 0 {
        return Err("--voice needs --seconds above 0 (the time each spoken task gets)".into());
    }
    Ok(a)
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT | --voice | --live] [--mode dry-run|background|guide|drive] \
     [--private NAME] [--seconds N] [--speak]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    exit_code(run_with_output(client_name, &a, backends, RunHooks::fake(), |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// The overlay's scene, from a client that has an overlay window.
    pub scene: Option<crate::overlay::SharedScene>,
    /// Reads replies aloud, from a client that can and was asked to (`--speak`).
    pub speaker: Option<crate::session::Speaker>,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target and no user input.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            scene: None,
            speaker: None,
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let cfg = session_config(client_name, a, hooks.target)?;
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    if let Some(scene) = hooks.scene {
        c.set_scene(scene);
    }
    if let Some(speaker) = hooks.speaker {
        c.set_speaker(speaker);
    }
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    c.capture_once()?;
    let outcome = match &a.text {
        None => Ok(()), // a connection check
        Some(text) => {
            c.send_text(text)?;
            c.set_status(crate::overlay::Status::Thinking);
            let start = Instant::now();
            wait_for_task(&mut c, Duration::from_secs(a.seconds), || start.elapsed())
        }
    };
    c.set_status(crate::overlay::Status::Idle);
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    for r in &c.results {
        output(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    for s in &c.said {
        output(format!("say: {s}"));
    }
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    outcome
}

/// Live mode: connect, then one always-on session until Esc twice (or
/// `budget`, for `--fake` runs and tests).
pub fn run_live_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut io: crate::live::LiveIo,
    budget: Option<Duration>,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    let cfg = session_config(client_name, a, hooks.target)?;
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    c.set_live();
    if let Some(scene) = hooks.scene {
        c.set_scene(scene);
    }
    if let Some(ask) = io.confirm.take() {
        c.set_confirmer(ask);
    }
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    let outcome = crate::live::live_loop(&mut c, &mut io, budget, &mut output);
    let released = c.release_input();
    for r in c.results.iter().filter(|r| !r.ok) {
        output(format!(
            "{} ok=false {}",
            r.cmd_id,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    output(format!("live: {} actions", c.results.len()));
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    outcome
}

/// The session's mode, consent and capture scope from the arguments. Drive
/// without the person's consent is refused before anything connects.
pub fn session_config(client_name: &str, a: &Args, target: TargetBinding) -> Result<ClientConfig, String> {
    if a.mode == Mode::Drive && !a.drive_consent {
        return Err(DRIVE_NEEDS_CONSENT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = a.mode;
    cfg.drive_consent = a.mode == Mode::Drive && a.drive_consent;
    // "Click by name" (KAARYA_FRONT_ELEMENTS=1): full-screen drive mode only.
    cfg.front_elements = a.mode == Mode::Drive
        && a.private.is_none()
        && std::env::var_os("KAARYA_FRONT_ELEMENTS").is_some_and(|v| v == "1");
    if let Some(name) = &a.private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: target,
            name: name.clone(),
        };
    }
    Ok(cfg)
}

/// Voice mode: connect, then push to talk until Esc twice (or `max_presses`,
/// for `--fake` runs and tests). Each spoken request gets `--seconds`.
pub fn run_voice_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut io: crate::voice::VoiceIo,
    max_presses: Option<usize>,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    let cfg = session_config(client_name, a, hooks.target)?;
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    if let Some(scene) = hooks.scene {
        c.set_scene(scene);
    }
    if let Some(speaker) = hooks.speaker {
        c.set_speaker(speaker);
    }
    if let Some(ask) = io.confirm.take() {
        c.set_confirmer(ask);
    }
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    let outcome = crate::voice::voice_loop(
        &mut c,
        &mut io,
        Duration::from_secs(a.seconds),
        max_presses,
        &mut output,
    );
    let released = c.release_input();
    for r in &c.results {
        output(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    for s in &c.said {
        output(format!("say: {s}"));
    }
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    outcome.map(|_| ())
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        if let Some(BrainEvent::TaskUpdated(t)) = event {
            match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err("task stopped".into()),
                _ => {}
            }
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
        // What Return would press, for the brain's safety gate (rate-limited inside).
        c.report_state()?;
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget));
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn voice_replaces_text_and_needs_time_per_request() {
        let a = parse_args(&s(&["--voice", "--private", "notepad", "--mode", "background"])).unwrap();
        assert!(a.voice && a.text.is_none());
        assert!(!parse_args(&s(&["--fake"])).unwrap().voice, "off by default");
        assert!(
            parse_args(&s(&["--voice", "--text", "hi"])).is_err(),
            "one or the other"
        );
        assert!(parse_args(&s(&["--voice", "--seconds", "0"])).is_err());
    }

    #[test]
    fn dry_run_is_the_default_and_drive_needs_consent() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        // Drive parses (the flag never carries consent); the session refuses it
        // until the binary's consent step has run.
        let drive = parse_args(&s(&["--mode", "drive"])).unwrap();
        assert!(!drive.drive_consent);
        assert_eq!(
            session_config("t", &drive, FAKE_TARGET).unwrap_err(),
            DRIVE_NEEDS_CONSENT
        );
        let allowed = Args {
            drive_consent: true,
            ..drive.clone()
        };
        let cfg = session_config("t", &allowed, FAKE_TARGET).unwrap();
        assert!(cfg.drive_consent && cfg.mode == Mode::Drive);
        // Consent never leaks into another mode.
        let bg = Args {
            mode: Mode::Background,
            drive_consent: true,
            ..drive
        };
        assert!(!session_config("t", &bg, FAKE_TARGET).unwrap().drive_consent);
        assert!(parse_args(&s(&["--drive-consent"])).is_err(), "no flag for it");
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
