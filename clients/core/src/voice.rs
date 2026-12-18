//! Push to talk, as the macOS client does it: hold the talk keys and the
//! microphone streams PCM16 24 kHz mono to the brain (media kind 2); release
//! them and `input.audio.end` goes out with the pointer. The brain transcribes
//! (on this computer with a local speech model such as `whisper:small`),
//! drops silence and noise, and starts the task itself. Then the loop waits
//! for the next press. Esc twice stops everything and ends voice mode; saying
//! "stop" stops the task like Esc twice (the brain decides that).
//!
//! OS-neutral: the binaries supply the microphone and the talk-key state.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::overlay::Status;
use crate::protocol::BrainEvent;
use crate::session::{Client, Confirmer};
use crate::transport::Transport;

/// The audio format the brain takes from the talk keys.
pub const RATE: u32 = 24_000;
/// Bytes per second of PCM16 mono at [`RATE`].
pub const BYTES_PER_SECOND: usize = RATE as usize * 2;
/// How often the loop looks at the talk keys and the microphone.
pub const TICK: Duration = Duration::from_millis(20);

/// The microphone: opened on each press, read while the keys are held,
/// closed on release.
pub trait Mic {
    /// Get the microphone ready when voice mode starts, without recording,
    /// so the first press does not lose its first words to the device opening.
    fn prepare(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Open (or resume) the default microphone.
    fn start(&mut self) -> Result<(), String>;
    /// PCM16 little-endian mono at [`RATE`] captured since the last call; may be empty.
    fn read(&mut self) -> Result<Vec<u8>, String>;
    /// Close (or pause) it. Never fails: a stop that fails leaves nothing to undo.
    fn stop(&mut self);
}

/// A sound for the user, so they know without looking when the microphone
/// is on: [`Cue::Listening`] plays before it starts (speak after the beep,
/// and the beep is not recorded), [`Cue::Sent`] after it stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Listening,
    Sent,
    /// The brain asks before an action: tap the talk keys to allow it.
    Confirm,
}

/// After a batch of commands ran, the next screenshot goes this soon (the
/// app has repainted by then): the brain waits about 1.5 s for a frame that
/// shows the effect of its last action, and plans on an older one otherwise
/// (on Windows that older frame made Claude type the same text twice).
pub const FRAME_AFTER_ACTION: Duration = Duration::from_millis(200);
/// While a voice task runs and nothing acted, the screen is refreshed this often.
pub const FRAME_REFRESH: Duration = Duration::from_secs(1);

/// When to share the screen while a voice task runs.
#[derive(Debug)]
pub struct FramePacer {
    last: Instant,
    after_action: Option<Instant>,
}

impl FramePacer {
    pub fn new(now: Instant) -> Self {
        FramePacer {
            last: now,
            after_action: None,
        }
    }

    /// Commands just ran: share the screen soon.
    pub fn acted(&mut self, now: Instant) {
        self.after_action = Some(now + FRAME_AFTER_ACTION);
    }

    /// Whether to capture now. `running`: a task this client started is
    /// still going (then the screen is also refreshed every second). A due
    /// after-action frame goes whatever `running` says: commands ran.
    pub fn due(&self, now: Instant, running: bool) -> bool {
        self.after_action.is_some_and(|at| now >= at) || (running && now.duration_since(self.last) >= FRAME_REFRESH)
    }

    pub fn captured(&mut self, now: Instant) {
        self.last = now;
        self.after_action = None;
    }
}

/// What a binary adds for voice mode.
pub struct VoiceIo {
    pub mic: Box<dyn Mic>,
    /// Whether the talk keys are held right now.
    pub talk_held: Box<dyn FnMut() -> bool>,
    /// The pointer in global screen pixels, sent with `input.audio.end`.
    pub pointer: Box<dyn FnMut() -> Option<(f64, f64)>>,
    /// The talk keys, for the help line ("Ctrl+Space").
    pub keys: String,
    /// Answers the brain's confirmations; see [`tap_to_confirm`]. None: the
    /// fixed policy answers (headless: every confirmation is declined).
    pub confirm: Option<Confirmer>,
    /// Plays the listening and sent sounds.
    pub cue: Box<dyn FnMut(Cue)>,
}

/// Confirmations in voice mode: the line is shown, and a tap of the talk keys
/// within `window` allows it. Nothing (or Esc twice) within that time declines
/// it, so the safe answer stays the default. Waits for the keys to be let go
/// both before (a press still held from talking does not count) and after.
pub fn tap_to_confirm(
    mut held: Box<dyn FnMut() -> bool>,
    keys: String,
    window: Duration,
    mut say: Box<dyn FnMut(String)>,
) -> Confirmer {
    Box::new(move |summary: &str| {
        say(format!(
            "confirm: {summary}\n  tap {keys} within {} s to allow it; otherwise it is not done.",
            window.as_secs()
        ));
        let let_go = |held: &mut Box<dyn FnMut() -> bool>, limit: Duration| {
            let t = Instant::now();
            while held() && t.elapsed() < limit {
                std::thread::sleep(TICK);
            }
        };
        let_go(&mut held, window);
        if held() {
            // Never let go since talking: no fresh press, so no answer.
            say("  not allowed (the keys were never let go).".into());
            return false;
        }
        let start = Instant::now();
        while start.elapsed() < window {
            if held() {
                let_go(&mut held, Duration::from_secs(5));
                say("  allowed.".into());
                return true;
            }
            std::thread::sleep(TICK);
        }
        say("  not allowed (no tap).".into());
        false
    })
}

/// How one press of the talk keys ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Spoken {
    /// The brain ran a task for it; `state` is its last state ("done", "stopped").
    Task { title: String, state: String },
    /// The brain answered with an error and started nothing ("No speech heard", ...).
    Refused { code: String, message: String },
    /// No task ended within the time allowed.
    TimedOut,
    /// Esc twice: voice mode ends.
    Stopped,
}

/// The brain's tasks as this client has seen them (`task.updated`, which the
/// brain also re-sends for old tasks), and which ones voice started.
#[derive(Debug, Default)]
struct TaskBook {
    /// id -> (title, state)
    seen: HashMap<String, (String, String)>,
    ours: HashSet<String>,
}

impl TaskBook {
    fn note(&mut self, event: &Option<BrainEvent>) {
        if let Some(BrainEvent::TaskUpdated(t)) = event {
            self.seen
                .insert(task_key(&t.task_id), (t.title.clone(), t.state.clone()));
        }
    }

    fn known(&self) -> HashSet<String> {
        self.seen.keys().cloned().collect()
    }

    /// A task voice started is still running: the plan needs fresh frames.
    fn ours_running(&self) -> bool {
        self.ours
            .iter()
            .any(|id| self.seen.get(id).is_some_and(|(_, state)| !is_final(state)))
    }
}

fn task_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn is_final(state: &str) -> bool {
    matches!(state, "done" | "stopped")
}

/// Run voice mode until Esc twice, or until `max_presses` presses were handled
/// (tests and `--fake` runs). Each press waits up to `budget` for its task.
pub fn voice_loop<T: Transport>(
    c: &mut Client<T>,
    io: &mut VoiceIo,
    budget: Duration,
    max_presses: Option<usize>,
    output: &mut dyn FnMut(String),
) -> Result<Vec<Spoken>, String> {
    output(format!(
        "voice: hold {} and speak, release to send. Esc twice ends voice mode.",
        io.keys
    ));
    if let Err(e) = io.mic.prepare() {
        output(format!("{e} (will try again when you hold {})", io.keys));
    }
    let mut outcomes = Vec::new();
    let mut tasks = TaskBook::default();
    let mut pacer = FramePacer::new(Instant::now());
    loop {
        if max_presses.is_some_and(|n| outcomes.len() >= n) {
            return Ok(outcomes);
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(outcomes);
        }
        if !(io.talk_held)() {
            // Idle: keep the brain's messages flowing. Nothing is captured,
            // unless a task voice started is still running (it ran past its
            // time here): its plan must see the screen as it is now.
            let event = c.pump(TICK)?;
            tasks.note(&event);
            if matches!(event, Some(BrainEvent::Commands(_))) {
                pacer.acted(Instant::now());
            }
            if matches!(event, Some(BrainEvent::TaskUpdated(_))) && !tasks.ours_running() {
                c.set_status(Status::Idle); // a task that ran past its time has ended
            }
            if let Some(BrainEvent::Error(e)) = &event {
                output(format!("brain: {}", e.message));
            }
            if pacer.due(Instant::now(), tasks.ours_running()) {
                c.capture_once()?;
                pacer.captured(Instant::now());
            }
            if tasks.ours_running() {
                c.report_state()?; // rate-limited inside
            }
            continue;
        }
        let outcome = press(c, io, budget, &mut tasks, &mut pacer, output)?;
        let stopped = outcome == Spoken::Stopped;
        outcomes.push(outcome);
        if stopped {
            return Ok(outcomes);
        }
    }
}

/// One press: stream the microphone while the keys are held, then send
/// `input.audio.end` and wait for what the brain makes of it.
fn press<T: Transport>(
    c: &mut Client<T>,
    io: &mut VoiceIo,
    budget: Duration,
    tasks: &mut TaskBook,
    pacer: &mut FramePacer,
    output: &mut dyn FnMut(String),
) -> Result<Spoken, String> {
    // The screen as the user starts talking, so the plan sees what they see.
    c.stop_speaking(); // the user talks: Kaarya stops
    share_screen(c, output)?;
    c.set_status(Status::Listening);
    (io.cue)(Cue::Listening);
    io.mic.start()?;
    output("listening... (release to send)".into());
    let mut sent = 0usize;
    let mut loudest = 0u16;
    let mut result = Ok(());
    while (io.talk_held)() {
        match io.mic.read().and_then(|pcm| {
            sent += pcm.len();
            loudest = loudest.max(peak(&pcm));
            c.send_audio(&pcm)
        }) {
            Ok(()) => {}
            Err(e) => {
                result = Err(e);
                break;
            }
        }
        if let Err(e) = c.poll_user() {
            result = Err(e);
            break;
        }
        if c.stopped() {
            io.mic.stop();
            return Ok(Spoken::Stopped);
        }
        // Keep the socket drained while talking; this is also the tick.
        match c.pump(TICK) {
            Ok(event) => tasks.note(&event),
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    // What arrived between the last read and the release.
    let tail = io.mic.read();
    io.mic.stop();
    (io.cue)(Cue::Sent);
    result?;
    let tail = tail?;
    sent += tail.len();
    loudest = loudest.max(peak(&tail));
    c.send_audio(&tail)?;
    share_screen(c, output)?;
    // Every task the brain has reported so far is not this press's.
    let before = tasks.known();
    c.end_audio((io.pointer)())?;
    output(format!(
        "sent {:.1} s of audio (loudest {}); transcribing on this computer...",
        sent as f64 / BYTES_PER_SECOND as f64,
        level(loudest)
    ));
    c.set_status(Status::Thinking);
    let spoken = wait_for_spoken_task(c, budget, tasks, pacer, &before)?;
    // A task that ran past its time here goes on: its pill stays.
    if spoken != Spoken::TimedOut {
        c.set_status(Status::Idle);
    }
    output(match &spoken {
        Spoken::Task { title, state } => format!("task \"{title}\": {state}"),
        Spoken::Refused { message, .. } => format!("not run: {message}"),
        Spoken::TimedOut => format!("no result within {} s", budget.as_secs()),
        Spoken::Stopped => "stopped: Esc pressed twice".into(),
    });
    Ok(spoken)
}

/// Send a frame now, and say so when none could be sent: the plan has
/// nothing to look at then (the target app closed or minimized, or the
/// privacy guard stopped capture). The reason is the client's local note.
fn share_screen<T: Transport>(c: &mut Client<T>, output: &mut dyn FnMut(String)) -> Result<bool, String> {
    let sent = c.capture_once()?;
    if !sent {
        let why = c.log.last().cloned().unwrap_or_else(|| "no frame".into());
        output(format!("screen not shared: {why}"));
    }
    Ok(sent)
}

/// The loudest sample of a PCM16 chunk.
fn peak(pcm: &[u8]) -> u16 {
    pcm.chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
        .max()
        .unwrap_or(0)
}

/// A peak as dBFS, the way recording levels are read: about -6 is loud
/// speech near the mic, below -40 is about silence.
fn level(peak: u16) -> String {
    if peak == 0 {
        return "silence: is the right microphone on and allowed?".into();
    }
    let db = 20.0 * (peak as f64 / 32768.0).log10();
    if db < -40.0 {
        format!("{db:.0} dBFS, very quiet: speak closer or check the microphone")
    } else {
        format!("{db:.0} dBFS")
    }
}

/// After `input.audio.end`: an audio error before any task means nothing ran;
/// otherwise follow this press's task (the first task id not in `before`;
/// the brain re-sends old ones) until it is done or stopped, refreshing the
/// screen once a second as a typed task does.
fn wait_for_spoken_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    tasks: &mut TaskBook,
    pacer: &mut FramePacer,
    before: &HashSet<String>,
) -> Result<Spoken, String> {
    let start = Instant::now();
    let mut mine: Option<String> = None;
    while start.elapsed() < budget {
        c.poll_user()?;
        if c.stopped() {
            return Ok(Spoken::Stopped);
        }
        let remaining = budget.saturating_sub(start.elapsed());
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        tasks.note(&event);
        if matches!(event, Some(BrainEvent::Commands(_))) {
            pacer.acted(Instant::now());
        }
        if c.stopped() {
            return Ok(Spoken::Stopped);
        }
        match event {
            Some(BrainEvent::Error(e)) if mine.is_none() && is_audio_error(&e.code) => {
                return Ok(Spoken::Refused {
                    code: e.code,
                    message: e.message,
                });
            }
            Some(BrainEvent::TaskUpdated(t)) => {
                let id = task_key(&t.task_id);
                if mine.is_none() && !before.contains(&id) {
                    tasks.ours.insert(id.clone());
                    mine = Some(id.clone());
                }
                if mine.as_deref() == Some(id.as_str()) && is_final(&t.state) {
                    return Ok(Spoken::Task {
                        title: t.title,
                        state: t.state,
                    });
                }
            }
            _ => {}
        }
        if pacer.due(Instant::now(), mine.is_some()) {
            c.capture_once()?;
            pacer.captured(Instant::now());
        }
        if mine.is_some() {
            // What Return would press, for the brain's safety gate (rate-limited inside).
            c.report_state()?;
        }
    }
    Ok(Spoken::TimedOut)
}

/// The brain's push-to-talk errors: "audio", "audio_empty", "audio_busy",
/// and the speech-to-text ones it reports under the same family.
fn is_audio_error(code: &str) -> bool {
    code == "audio" || code.starts_with("audio_") || code == "stt"
}

/// A fake microphone for `--fake` runs and tests: a 440 Hz tone, loud enough
/// for the brain's silence check, at real time (what a mic gives between reads).
pub struct ToneMic {
    started: Option<Instant>,
    sent_samples: u64,
    phase: f64,
}

impl ToneMic {
    pub fn new() -> Self {
        ToneMic {
            started: None,
            sent_samples: 0,
            phase: 0.0,
        }
    }
}

impl Default for ToneMic {
    fn default() -> Self {
        Self::new()
    }
}

impl Mic for ToneMic {
    fn start(&mut self) -> Result<(), String> {
        self.started = Some(Instant::now());
        self.sent_samples = 0;
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>, String> {
        let Some(t0) = self.started else {
            return Ok(Vec::new());
        };
        let due = (t0.elapsed().as_secs_f64() * RATE as f64) as u64;
        let n = due.saturating_sub(self.sent_samples);
        self.sent_samples = due;
        let mut out = Vec::with_capacity(n as usize * 2);
        let step = 2.0 * std::f64::consts::PI * 440.0 / RATE as f64;
        for _ in 0..n {
            let s = (self.phase.sin() * 0.3 * i16::MAX as f64) as i16;
            out.extend_from_slice(&s.to_le_bytes());
            self.phase = (self.phase + step) % (2.0 * std::f64::consts::PI);
        }
        Ok(out)
    }

    fn stop(&mut self) {
        self.started = None;
    }
}

/// Talk keys for `--fake` runs and tests: pressed `after` the first look, held for `hold`, once.
pub fn scripted_talk(after: Duration, hold: Duration) -> Box<dyn FnMut() -> bool> {
    scripted_presses(vec![(after, hold)])
}

/// Talk keys pressed at each `(after, hold)`, timed from the first look.
pub fn scripted_presses(presses: Vec<(Duration, Duration)>) -> Box<dyn FnMut() -> bool> {
    let mut t0: Option<Instant> = None;
    Box::new(move || {
        let t = t0.get_or_insert_with(Instant::now).elapsed();
        presses.iter().any(|&(after, hold)| t >= after && t < after + hold)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes;
    use crate::media::{self, MediaKind};
    use crate::protocol::{SessionCreated, encode};
    use crate::session::ClientConfig;
    use crate::transport::{Incoming, MemTransport, mem_pair};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use std::thread;

    /// What the fake brain saw: the audio bytes and the `input.audio.end` data.
    #[derive(Default)]
    struct Seen {
        audio: usize,
        chunks: u32,
        ends: Vec<Value>,
        frames: u32,
    }

    /// A minimal brain on the other end: answers session.create, collects
    /// audio, and on input.audio.end replies with `reply` events.
    fn brain(
        mut t: MemTransport,
        replies: Vec<Vec<(&'static str, Value)>>,
        seen: Arc<Mutex<Seen>>,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let mut replies = replies.into_iter();
            loop {
                match t.recv(Duration::from_secs(5)) {
                    Ok(Some(Incoming::Text(text))) => {
                        let v: Value = serde_json::from_str(&text).unwrap();
                        match v["type"].as_str().unwrap() {
                            "session.create" => {
                                let created = SessionCreated {
                                    session: "s_test".into(),
                                    brain: "fake-brain".into(),
                                    provider: None,
                                    decider: None,
                                };
                                t.send_text(encode("session.created", None, 0.0, 1, &created)).unwrap();
                            }
                            "input.audio.end" => {
                                seen.lock().unwrap().ends.push(v["data"].clone());
                                for (i, (kind, data)) in replies.next().unwrap_or_default().into_iter().enumerate() {
                                    t.send_text(encode(kind, Some("s_test"), 0.0, 10 + i as u64, &data))
                                        .unwrap();
                                }
                            }
                            _ => {}
                        }
                    }
                    Ok(Some(Incoming::Binary(b))) => {
                        let (kind, _, _, payload) = media::decode(&b).unwrap();
                        let mut s = seen.lock().unwrap();
                        match kind {
                            MediaKind::AudioIn => {
                                s.audio += payload.len();
                                s.chunks += 1;
                            }
                            MediaKind::ScreenFrame => s.frames += 1,
                            MediaKind::VoiceOut => {}
                        }
                    }
                    Ok(Some(Incoming::Closed)) | Err(_) => return,
                    Ok(None) => return,
                }
            }
        })
    }

    fn run(reply: Vec<(&'static str, Value)>, hold: Duration) -> (Vec<Spoken>, Vec<String>, Arc<Mutex<Seen>>) {
        run_presses(vec![reply], vec![(Duration::from_millis(50), hold)])
    }

    fn run_presses(
        replies: Vec<Vec<(&'static str, Value)>>,
        presses: Vec<(Duration, Duration)>,
    ) -> (Vec<Spoken>, Vec<String>, Arc<Mutex<Seen>>) {
        let n = presses.len();
        let cues = Arc::new(Mutex::new(Vec::new()));
        let (client_end, brain_end) = mem_pair();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let handle = brain(brain_end, replies, seen.clone());
        let (backends, _) = fakes::backends(None);
        let mut c = Client::new(ClientConfig::new("test"), client_end, backends);
        c.start(Duration::from_secs(5)).unwrap();
        let mut io = VoiceIo {
            mic: Box::new(ToneMic::new()),
            talk_held: scripted_presses(presses),
            pointer: Box::new(|| Some((640.4, 360.6))),
            keys: "Ctrl+Space".into(),
            confirm: None,
            cue: {
                let cues = cues.clone();
                Box::new(move |c| cues.lock().unwrap().push(c))
            },
        };
        let mut lines = Vec::new();
        let outcomes = voice_loop(&mut c, &mut io, Duration::from_secs(3), Some(n), &mut |l| lines.push(l)).unwrap();
        drop(c);
        handle.join().unwrap();
        assert_eq!(
            *cues.lock().unwrap(),
            [Cue::Listening, Cue::Sent].repeat(n),
            "a sound when the microphone starts and when it stops, every press"
        );
        (outcomes, lines, seen)
    }

    #[test]
    fn the_screen_is_shared_right_after_an_action_and_every_second_while_a_task_runs() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = FramePacer::new(t0);
        assert!(!p.due(ms(500), true), "not before a second");
        assert!(p.due(ms(1000), true), "every second while running");
        assert!(!p.due(ms(5000), false), "idle with no task: nothing shared");
        p.captured(ms(1000));
        // Commands run 100 ms later: the next frame goes 200 ms after them,
        // long before the one-second refresh and inside the brain's wait.
        p.acted(ms(1100));
        assert!(!p.due(ms(1250), true));
        assert!(p.due(ms(1300), true));
        assert!(
            p.due(ms(1300), false),
            "commands ran: shared even when the task is not ours"
        );
        p.captured(ms(1300));
        assert!(!p.due(ms(1400), true), "one frame per batch");
        assert!(p.due(ms(2300), true));
    }

    #[test]
    fn a_press_streams_audio_and_ends_with_the_pointer() {
        let reply = vec![
            (
                "task.updated",
                json!({"task_id": "t1", "state": "active", "title": "Open Notepad"}),
            ),
            (
                "task.updated",
                json!({"task_id": "t1", "state": "done", "title": "Open Notepad"}),
            ),
        ];
        let (outcomes, lines, seen) = run(reply, Duration::from_millis(400));
        assert_eq!(
            outcomes,
            vec![Spoken::Task {
                title: "Open Notepad".into(),
                state: "done".into()
            }]
        );
        let s = seen.lock().unwrap();
        // About 0.4 s of 24 kHz PCM16 (19 200 bytes), in several chunks, even sized.
        assert!(s.audio >= 12_000 && s.audio <= 30_000, "audio bytes {}", s.audio);
        assert!(s.chunks >= 3, "chunks {}", s.chunks);
        assert_eq!(s.audio % 2, 0);
        assert_eq!(
            s.ends,
            vec![json!({"pointer": {"x": 640.0, "y": 361.0}})],
            "pointer rounded"
        );
        assert!(s.frames >= 2, "a frame at the press and one at the release");
        assert!(lines.iter().any(|l| l.contains("Ctrl+Space")));
        assert!(lines.iter().any(|l| l.contains("task \"Open Notepad\": done")));
    }

    #[test]
    fn each_press_follows_its_own_task_not_an_old_one_the_brain_resends() {
        // What happened on Windows: the brain re-sends the whole task list, so
        // the second press first saw the first task's "stopped" again.
        let first = vec![
            (
                "task.updated",
                json!({"task_id": 1, "state": "active", "title": "My voice."}),
            ),
            (
                "task.updated",
                json!({"task_id": 1, "state": "stopped", "title": "My voice."}),
            ),
        ];
        let second = vec![
            (
                "task.updated",
                json!({"task_id": 1, "state": "stopped", "title": "My voice."}),
            ),
            (
                "task.updated",
                json!({"task_id": 2, "state": "active", "title": "Type Hello in Notepad"}),
            ),
            (
                "task.updated",
                json!({"task_id": 2, "state": "done", "title": "Type Hello in Notepad"}),
            ),
        ];
        let presses = vec![
            (Duration::from_millis(50), Duration::from_millis(200)),
            (Duration::from_millis(700), Duration::from_millis(200)),
        ];
        let (outcomes, _, seen) = run_presses(vec![first, second], presses);
        assert_eq!(
            outcomes,
            vec![
                Spoken::Task {
                    title: "My voice.".into(),
                    state: "stopped".into()
                },
                Spoken::Task {
                    title: "Type Hello in Notepad".into(),
                    state: "done".into()
                },
            ]
        );
        assert_eq!(seen.lock().unwrap().ends.len(), 2);
    }

    #[test]
    fn the_task_book_tracks_only_voice_tasks_as_running() {
        let mut b = TaskBook::default();
        let upd = |id: Value, state: &str| {
            Some(BrainEvent::TaskUpdated(crate::protocol::TaskUpdated {
                task_id: id,
                state: state.into(),
                title: "t".into(),
            }))
        };
        b.note(&upd(json!(7), "active")); // an old task from another run: not ours
        assert!(!b.ours_running());
        b.ours.insert("8".into());
        b.note(&upd(json!(8), "active"));
        assert!(b.ours_running(), "numeric ids and string keys agree");
        b.note(&upd(json!(8), "done"));
        assert!(!b.ours_running());
        assert_eq!(task_key(&json!("t_9")), "t_9");
    }

    #[test]
    fn no_speech_heard_ends_the_press_without_a_task() {
        let reply = vec![("error", json!({"code": "audio", "message": "No speech heard"}))];
        let (outcomes, lines, _) = run(reply, Duration::from_millis(200));
        assert_eq!(
            outcomes,
            vec![Spoken::Refused {
                code: "audio".into(),
                message: "No speech heard".into()
            }]
        );
        assert!(lines.iter().any(|l| l == "not run: No speech heard"));
    }

    #[test]
    fn the_tone_mic_gives_real_time_pcm16_and_nothing_when_stopped() {
        let mut m = ToneMic::new();
        assert!(m.read().unwrap().is_empty(), "nothing before start");
        m.start().unwrap();
        thread::sleep(Duration::from_millis(100));
        let pcm = m.read().unwrap();
        // ~100 ms at 24 kHz = 2 400 samples = 4 800 bytes (scheduling slack allowed).
        assert!(pcm.len() >= 4_000 && pcm.len() <= 12_000, "{} bytes", pcm.len());
        assert_eq!(pcm.len() % 2, 0);
        let loudest = pcm
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
            .max()
            .unwrap();
        assert!(loudest > 5_000, "loud enough for the brain's silence check: {loudest}");
        m.stop();
        assert!(m.read().unwrap().is_empty(), "nothing after stop");
    }

    #[test]
    fn scripted_keys_press_once() {
        let mut held = scripted_talk(Duration::from_millis(30), Duration::from_millis(60));
        assert!(!held());
        thread::sleep(Duration::from_millis(50));
        assert!(held());
        thread::sleep(Duration::from_millis(60));
        assert!(!held());
    }

    #[test]
    fn a_tap_allows_and_no_tap_declines() {
        let quiet = |lines: &Arc<Mutex<Vec<String>>>| {
            let lines = lines.clone();
            Box::new(move |l: String| lines.lock().unwrap().push(l)) as Box<dyn FnMut(String)>
        };
        let lines = Arc::new(Mutex::new(Vec::new()));
        // Keys tapped 100 ms after the question.
        let mut ask = tap_to_confirm(
            scripted_talk(Duration::from_millis(100), Duration::from_millis(80)),
            "Ctrl+Space".into(),
            Duration::from_secs(2),
            quiet(&lines),
        );
        assert!(ask("Type \"hello\""));
        assert!(lines.lock().unwrap()[0].contains("confirm: Type \"hello\""));
        // Never tapped: declined when the window ends.
        let lines = Arc::new(Mutex::new(Vec::new()));
        let mut ask = tap_to_confirm(
            Box::new(|| false),
            "Ctrl+Space".into(),
            Duration::from_millis(150),
            quiet(&lines),
        );
        assert!(!ask("Type \"hello\""));
        assert!(lines.lock().unwrap().iter().any(|l| l.contains("not allowed")));
        // Still held from talking for the whole window: that is not a tap.
        let mut ask = tap_to_confirm(
            Box::new(|| true),
            "Ctrl+Space".into(),
            Duration::from_millis(150),
            Box::new(|_| {}),
        );
        assert!(!ask("Type \"hello\""));
    }

    #[test]
    fn levels_read_like_a_meter() {
        assert_eq!(peak(&[0, 0, 0x00, 0x80]), 32768, "i16::MIN is the loudest");
        assert_eq!(level(16384), "-6 dBFS");
        assert!(level(100).contains("very quiet"));
        assert!(level(0).starts_with("silence"));
    }

    #[test]
    fn audio_errors_are_recognised() {
        for code in ["audio", "audio_empty", "audio_busy", "stt"] {
            assert!(is_audio_error(code), "{code}");
        }
        assert!(!is_audio_error("planner"));
    }
}
