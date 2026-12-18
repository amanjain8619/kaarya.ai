//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends, OPEN_NOT_FRONT};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::overlay::{self, SharedScene, Status};
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "kaarya-windows/0.1".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// "Click by name": in full-screen drive mode, answer the brain's
    /// `ax.query` with the controls of the window in front (their names and
    /// places), so the planner picks a button from a list instead of
    /// guessing pixels. Off unless the person turned it on: it reads the
    /// front app's accessibility tree.
    pub front_elements: bool,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            front_elements: false,
        }
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;
/// While a task may act, client.state goes at most this often. The brain
/// trusts a focus report only once it arrives 1.2 s after the last line that
/// moved focus (dispatch.FOCUS_REPORT_LAG_S), so it must keep coming.
pub const STATE_EVERY: Duration = Duration::from_millis(400);
/// Caps on the app text in a focus report.
const FOCUS_ROLE_CHARS: usize = 64;
const FOCUS_TITLE_CHARS: usize = 200;
const FRONT_WINDOW_CHARS: usize = 96;
/// How many open windows client.state lists.
const OPEN_WINDOWS: usize = 10;
const FOCUS_CONTEXT_CHARS: usize = 300;

/// Speaks a reply aloud (Some), or stops speaking at once (None).
pub type Speaker = Box<dyn FnMut(Option<&str>)>;
/// At most this much of a written answer is read aloud.
const SPOKEN_CHARS: usize = 600;

/// Answers one confirmation (its summary) with whether the user allowed it.
pub type Confirmer = Box<dyn FnMut(&str) -> bool>;

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    /// Push to talk: numbers the microphone chunks (media kind 2).
    audio_seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    in_flight: Vec<String>,
    /// This client runs Live mode (microphone in, the model's voice out).
    live: bool,
    /// Reads replies aloud, when the user turned that on.
    speaker: Option<Speaker>,
    /// The overlay's drawings, when this client has an overlay window.
    scene: Option<SharedScene>,
    /// The last command that ran (a focus report's `after_cmd`).
    last_ran: Option<String>,
    last_state: Option<Instant>,
    stopped: bool,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// Asks the user present at the machine (voice mode) instead of the
    /// fixed policy; returns whether they allowed the line.
    confirmer: Option<Confirmer>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            audio_seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            in_flight: Vec::new(),
            live: false,
            speaker: None,
            scene: None,
            last_ran: None,
            last_state: None,
            stopped: false,
            monitor: None,
            confirmer: None,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        if self.scene.is_some() {
            capabilities.push("draw".to_string()); // an overlay window shows drawing lines
        }
        if self.live {
            capabilities.extend(["live".to_string(), "voice.out".to_string()]);
        }
        let create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays: self.b.capture.displays(),
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
        };
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(BrainEvent::SessionCreated(c)) = self.pump(deadline - Instant::now())? {
                return Ok(c);
            }
        }
        Err("no session.created from the brain".into())
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    /// Push to talk: one chunk of microphone audio, PCM16 little endian,
    /// 24 kHz mono (media kind 2). The brain keeps it until `end_audio`.
    pub fn send_audio(&mut self, pcm: &[u8]) -> Result<(), String> {
        if pcm.is_empty() {
            return Ok(());
        }
        if pcm.len() % 2 != 0 {
            return Err("microphone: PCM16 chunk with an odd byte count".into());
        }
        self.audio_seq = self.audio_seq.wrapping_add(1);
        self.t
            .send_binary(media::encode(MediaKind::AudioIn, self.now(), self.audio_seq, pcm))
    }

    /// Push to talk released: `input.audio.end`, with the pointer in global
    /// screen pixels so a spoken "click" lands where the user points (as the
    /// macOS client does). The brain transcribes what it got and starts the task.
    pub fn end_audio(&mut self, pointer: Option<(f64, f64)>) -> Result<(), String> {
        let data = match pointer {
            Some((x, y)) if x.is_finite() && y.is_finite() => {
                json!({ "pointer": { "x": x.round(), "y": y.round() } })
            }
            _ => json!({}),
        };
        self.send(ev::INPUT_AUDIO_END, &data)
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size)?;
        let (elements, truncated) = privacy::element_table(&tree, target, size);
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let text = match self.t.recv(timeout)? {
            None => return Ok(None),
            // The live model's voice; any other binary frame is not for a client.
            Some(Incoming::Binary(b)) => {
                return Ok(match media::decode(&b) {
                    Ok((MediaKind::VoiceOut, _, _, pcm)) if !self.stopped => Some(BrainEvent::Voice(pcm.to_vec())),
                    _ => None,
                });
            }
            Some(Incoming::Closed) => return Err("brain closed the session".into()),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => self.labels.push(l.label.clone()),
            BrainEvent::Say(s) => {
                self.said.push(s.text.clone());
                self.caption(&s.text);
                self.speak(&s.text);
            }
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                if c.cmds.iter().any(|cmd| overlay::parse(&cmd.line).is_none()) {
                    self.set_status(Status::Working);
                }
                let mut results: Vec<CommandResult> = Vec::new();
                for (i, cmd) in c.cmds.iter().enumerate() {
                    // In flight: this command and the ones after it.
                    self.in_flight = c.cmds[i..].iter().map(|c| c.cmd_id.clone()).collect();
                    if let Some(step) = overlay::step_text(&cmd.line) {
                        self.set_step(Some(&step));
                    }
                    // The user moves first: a takeover or Esc twice since the
                    // last command NACKs the rest, which then never run.
                    if self.poll_user()? != Decision::Ignore {
                        let at = self.now();
                        results.extend(c.cmds[i..].iter().map(|c| CommandResult {
                            cmd_id: c.cmd_id.clone(),
                            ok: false,
                            at,
                            error: Some("bad_command: interrupted by the user".into()),
                            observed: None,
                        }));
                        break;
                    }
                    let result = self.execute(cmd);
                    let behind = result.error.as_deref().is_some_and(|e| e.starts_with(OPEN_NOT_FRONT));
                    results.push(result);
                    self.last_ran = Some(cmd.cmd_id.clone());
                    if behind {
                        // The app this batch opened is not in front: what
                        // follows would type into another window. None of it runs.
                        let at = self.now();
                        results.extend(c.cmds[i + 1..].iter().map(|c| CommandResult {
                            cmd_id: c.cmd_id.clone(),
                            ok: false,
                            at,
                            error: Some("bad_command: not run, the app opened before it is not in front".into()),
                            observed: None,
                        }));
                        break;
                    }
                }
                self.in_flight.clear();
                self.results.extend(results.iter().cloned());
                self.send(ev::COMMAND_RESULTS, &CommandResults { results })?;
                // The brain plans its next turn from the state it has: the
                // next report goes out at once, not up to STATE_EVERY later.
                self.last_state = None;
                // Until the next line arrives the model is looking and thinking.
                self.set_step(Some("Looking at the screen"));
            }
            BrainEvent::ConfirmRequest(r) => {
                self.set_status(Status::Confirm);
                let approved = !self.stopped
                    && match self.confirmer.as_mut() {
                        Some(ask) => ask(&r.summary),
                        None => self.cfg.confirm == ConfirmPolicy::Approve,
                    };
                self.set_status(Status::Working);
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(),
                        approved,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements. Without one: nothing (no
                // app is read), unless this is full-screen drive mode with
                // "click by name" on; then the app in front, and only it.
                let front = self.cfg.front_elements
                    && self.cfg.mode == Mode::Drive
                    && matches!(self.cfg.scope, CaptureScope::FullScreen { .. });
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    // A window that cannot be read (elevated, gone) is an empty list, never an error.
                    (None, Some(m)) if front => match self.b.ax.front_tree(m.region, m.frame) {
                        Ok(Some((target, tree))) => {
                            (privacy::front_element_table(&tree, target, m.frame).0, Some(m.frame))
                        }
                        _ => (Vec::new(), Some(m.frame)),
                    },
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            BrainEvent::TaskUpdated(_)
            | BrainEvent::LiveState(_)
            | BrainEvent::LiveTranscript(_)
            | BrainEvent::LiveActivity(_)
            | BrainEvent::Voice(_)
            | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        // Drawing lines only draw on the overlay, in every mode.
        if let Some(parsed) = overlay::parse(&c.line) {
            let d = parsed.map_err(|e| format!("bad_command: {e}"))?;
            return self.draw(c, &d);
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        // Keys and text have no place on the screenshot, so an old one does
        // not matter to them. Seen on a real PC: a `press return` that had
        // waited 13 s for the user's approval was refused because its
        // screenshot was no longer kept, and the task stopped.
        let keys_only = matches!(&line, Line::Type { .. } | Line::Press { .. });
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .or(if keys_only { self.frames.back() } else { None })
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        self.show_click(&events);
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                Err(e)
            }
        }
    }

    /// Live mode: ask the brain to start its always-on session (`speak`:
    /// play the live model's voice). The answer is a `live.state` event.
    pub fn live_start(&mut self, speak: bool) -> Result<(), String> {
        self.send(ev::LIVE_START, &LiveStart { provider: None, speak })
    }

    pub fn live_stop(&mut self) -> Result<(), String> {
        self.send(ev::LIVE_STOP, &json!({}))
    }

    /// Advertise Live mode (capabilities `live` and `voice.out`). Call before `start`.
    pub fn set_live(&mut self) {
        self.live = true;
    }

    /// Read replies aloud: `say` lines and written answers.
    pub fn set_speaker(&mut self, speaker: Speaker) {
        self.speaker = Some(speaker);
    }

    /// Say `text` aloud (nothing without a speaker, or once stopped).
    pub fn speak(&mut self, text: &str) {
        if self.stopped || text.trim().is_empty() {
            return;
        }
        if let Some(s) = self.speaker.as_mut() {
            s(Some(text));
        }
    }

    /// Stop speaking at once: the user talks, takes over or presses Esc twice.
    pub fn stop_speaking(&mut self) {
        if let Some(s) = self.speaker.as_mut() {
            s(None);
        }
    }

    /// Give this client an overlay: drawing lines are shown on it and the
    /// session says so (capability `draw`). Call before `start`.
    pub fn set_scene(&mut self, scene: SharedScene) {
        self.scene = Some(scene);
    }

    /// What the agent says, written at the bottom of the overlay (nothing without one).
    pub fn caption(&mut self, text: &str) {
        if let Some(scene) = &self.scene
            && let Ok(mut s) = scene.lock()
        {
            s.set_caption(text, Instant::now());
        }
    }

    /// What the agent is doing right now, for the pill (nothing without an overlay).
    pub fn set_step(&mut self, step: Option<&str>) {
        if let Some(scene) = &self.scene
            && let Ok(mut s) = scene.lock()
        {
            s.set_step(step);
        }
    }

    /// The status pill on the overlay (nothing without one).
    pub fn set_status(&mut self, status: Status) {
        if let Some(scene) = &self.scene
            && let Ok(mut s) = scene.lock()
        {
            s.set_status(status);
        }
    }

    /// One drawing line: onto the overlay, never input. Without an overlay
    /// it is acknowledged as no input, as `point` always was.
    fn draw(&mut self, c: &WireCommand, d: &overlay::DrawLine) -> Result<Value, String> {
        // The written answer is also the spoken one.
        if d.verb == "answer"
            && let Some(text) = &d.text
        {
            let spoken: String = overlay::plain(text).chars().take(SPOKEN_CHARS).collect();
            self.speak(&spoken);
        }
        let Some(scene) = &self.scene else {
            return Ok(json!({ "via": "noop" }));
        };
        let seq = c.frame_seq.or(c.seq);
        let m = self
            .frames
            .iter()
            .find(|(s, _)| Some(*s) == seq)
            .or(self.frames.back())
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        // `#N`: the element's rect from the table the command names.
        let element = match (d.element, &c.element) {
            (Some(n), Some(r)) if r.n == n => self
                .tables
                .iter()
                .find(|(t, _)| *t == r.table)
                .and_then(|(_, table)| table.iter().find(|e| e.n == Some(n)))
                .map(|e| [e.x, e.y, e.w, e.h]),
            _ => None,
        };
        let map = overlay::Map {
            region: m.region,
            frame: m.frame,
        };
        let mut scene = scene.lock().map_err(|_| "bad_command: the overlay stopped")?;
        scene.apply(d, map, element, Instant::now())?;
        Ok(json!({ "via": "overlay" }))
    }

    /// A ring on the overlay where a click lands (or would, in a dry run).
    fn show_click(&mut self, events: &[plan::PlannedEvent]) {
        let Some(scene) = &self.scene else { return };
        let mut at = None;
        for e in events {
            match e {
                plan::PlannedEvent::MouseMove { x, y } => at = Some((*x, *y)),
                plan::PlannedEvent::MouseDown { .. } => {
                    if let (Some((x, y)), Ok(mut s)) = (at, scene.lock()) {
                        s.acted_at(x, y, Instant::now());
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Let the user answer confirmations (voice mode: they are at the
    /// machine). Without one, the fixed [`ConfirmPolicy`] answers.
    pub fn set_confirmer(&mut self, ask: Confirmer) {
        self.confirmer = Some(ask);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it; drive mode
    /// starts it through the backend (`Input::open`); background does not.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        // Starting an app brings it in front of the user: drive mode only.
        if self.cfg.mode != Mode::Drive {
            return Err("bad_command: this client opens apps in drive mode only".into());
        }
        if self.binding().is_some() {
            // Private mode shares one running app: nothing else is started.
            return Err("bad_command: the shared app is already open; work in its window".into());
        }
        let via = self.b.input.open(name)?;
        Ok(json!({ "via": via, "open": "app" }))
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.in_flight.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        if d != Decision::Ignore {
            self.stop_speaking();
        }
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                NackScope::Escape
            }
        };
        let released = self.release_input();
        let nack = InputNack {
            scope,
            cmd_ids: self.in_flight.clone(),
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus: None,
            front_window: None,
            open_windows: None,
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// `client.state` while a task may act, at most every [`STATE_EVERY`]:
    /// held keys, the pointer, and what Space or Return would press now
    /// (`ax_focus`: role and name, never a value; from the target app in
    /// Private mode, else whatever has keyboard focus). Without it the
    /// brain's safety gate cannot tell an address bar from a Send button and
    /// asks the user before every Return. Returns whether it was sent.
    pub fn report_state(&mut self) -> Result<bool, String> {
        if self.stopped || self.cfg.mode.posts_nothing() {
            return Ok(false);
        }
        if self.last_state.is_some_and(|t| t.elapsed() < STATE_EVERY) {
            return Ok(false);
        }
        self.last_state = Some(Instant::now());
        // Taken before the read: a command that runs later makes it stale.
        let after_cmd = self.last_ran.clone();
        let clip = |s: &str, n: usize| -> String { s.trim().chars().take(n).collect() };
        let ax_focus = self.b.ax.focus(self.binding()).and_then(|f| {
            let role = clip(&f.role, FOCUS_ROLE_CHARS);
            (!role.is_empty()).then(|| AxFocus {
                role,
                title: clip(&f.title, FOCUS_TITLE_CHARS),
                context: f
                    .context
                    .as_deref()
                    .map(|c| clip(c, FOCUS_CONTEXT_CHARS))
                    .filter(|c| !c.is_empty()),
                after_cmd,
            })
        });
        let (x, y) = self.b.input.pointer().unwrap_or((0.0, 0.0));
        // Drive mode on the whole screen types into the front window: name it.
        let front_window = (self.cfg.mode == Mode::Drive && self.binding().is_none())
            .then(|| self.b.input.front())
            .flatten()
            .map(|f| clip(&f, FRONT_WINDOW_CHARS))
            .filter(|f| !f.is_empty());
        // And what else is open, so "the window playing the music" can be found.
        let open_windows = (self.cfg.mode == Mode::Drive && self.binding().is_none())
            .then(|| {
                self.b
                    .input
                    .windows()
                    .iter()
                    .map(|w| clip(w, FRONT_WINDOW_CHARS))
                    .filter(|w| !w.is_empty())
                    .take(OPEN_WINDOWS)
                    .collect::<Vec<_>>()
            })
            .filter(|w| !w.is_empty());
        let state = ClientState {
            held: self.b.input.held(),
            frontmost_app: None,
            pointer: Point {
                x: x.round(),
                y: y.round(),
            },
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus,
            front_window,
            open_windows,
        };
        self.send(ev::CLIENT_STATE, &state)?;
        Ok(true)
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}
