//! Live mode: one always-on session with a realtime model. The microphone
//! streams all the time (no talk key), the screen goes as about one frame a
//! second, the model's voice plays as it arrives, and its actions come back
//! as ordinary `computer.commands` through the same safety gate.
//!
//! What a binary adds is in [`LiveIo`]: the microphone, the audio output and
//! the talk keys. Here they mean "be quiet": holding them stops the agent's
//! voice at once.
//!
//! Echo. A microphone next to speakers hears the agent's own voice, and the
//! model would then interrupt itself. Without `duplex` the microphone sends
//! silence while the agent's voice plays and for a moment after it (half
//! duplex: cut in with the talk keys, or Esc twice). With headphones,
//! `duplex` keeps the microphone open so the user can talk over it.

use std::time::{Duration, Instant};

use crate::overlay::Status;
use crate::protocol::BrainEvent;
use crate::session::{Client, Confirmer};
use crate::transport::Transport;
use crate::voice::{FramePacer, Mic, TICK};

/// Plays the live model's voice (PCM16, 24 kHz, mono).
pub trait AudioOut {
    /// Queue audio to play.
    fn play(&mut self, pcm: &[u8]);
    /// Feed the device from the queue; called every tick.
    fn tick(&mut self) {}
    /// Something is still playing or queued.
    fn busy(&mut self) -> bool;
    /// Stop at once and drop what is queued.
    fn flush(&mut self);
}

pub struct LiveIo {
    pub mic: Box<dyn Mic>,
    pub out: Box<dyn AudioOut>,
    /// The talk keys are held: the agent stops talking.
    pub hush: Box<dyn FnMut() -> bool>,
    /// Shown in the hints.
    pub keys: String,
    /// The microphone stays open while the agent talks (headphones).
    pub duplex: bool,
    /// Play the live model's voice. Off: its words are only written on the
    /// screen (the overlay's caption), and the microphone never pauses.
    pub speak: bool,
    pub confirm: Option<Confirmer>,
}

/// After the agent's voice ends the microphone stays closed this long
/// (half duplex): the room is still ringing with it.
pub const ECHO_TAIL: Duration = Duration::from_millis(350);
/// How long the brain may take to start the live session.
const START_TIMEOUT: Duration = Duration::from_secs(20);

/// Run Live mode until Esc twice, the brain ending it, or `budget` (tests and
/// `--fake` runs; None: no limit). Lines for the user go to `output`.
pub fn live_loop<T: Transport>(
    c: &mut Client<T>,
    io: &mut LiveIo,
    budget: Option<Duration>,
    output: &mut dyn FnMut(String),
) -> Result<(), String> {
    io.mic.prepare()?;
    c.capture_once()?;
    c.live_start(io.speak)?;
    output("live: connecting to the live model...".into());
    let started = Instant::now();
    let mut on = false;
    let mut frame_every = Duration::from_secs(1);
    let mut pacer = FramePacer::new(Instant::now());
    let mut last_frame = Instant::now();
    let mut quiet_until = Instant::now();
    let mut said = (String::new(), String::new()); // the last final line of the user and of the agent
    // Tasks the planner is working on now (hybrid Live mode hands it every action).
    let mut active: std::collections::HashSet<String> = std::collections::HashSet::new();
    let result = loop {
        if budget.is_some_and(|b| started.elapsed() >= b) {
            break Ok(());
        }
        c.poll_user()?;
        if c.stopped() {
            break Ok(());
        }
        if !on && started.elapsed() > START_TIMEOUT {
            break Err("live mode did not start in time".to_string());
        }
        match c.pump(TICK)? {
            Some(BrainEvent::LiveState(s)) if s.on => {
                on = true;
                if let Some(fps) = s.fps.filter(|f| *f > 0.0) {
                    frame_every = Duration::from_secs_f64((1.0 / fps).clamp(0.5, 5.0));
                }
                io.mic.start()?;
                c.set_status(Status::Live);
                output(format!(
                    "live: on with {}. Just talk. Hold {} to cut in; Esc twice stops.",
                    s.provider.unwrap_or_default(),
                    io.keys
                ));
            }
            Some(BrainEvent::LiveState(s)) => {
                break match s.error {
                    None if on => Ok(()), // the brain ended it
                    None => Err("live mode: the live session did not start".to_string()),
                    Some(why) => Err(format!("live mode: {why}")),
                };
            }
            Some(BrainEvent::Voice(pcm)) => io.out.play(&pcm),
            Some(BrainEvent::LiveActivity(a)) => {
                // The user talks over the agent, or the model was cut off: stop its voice.
                if (a.who == "user" && a.active) || a.interrupted {
                    io.out.flush();
                }
            }
            Some(BrainEvent::LiveTranscript(t)) if t.role != "user" && !t.is_final => {
                c.caption(&t.text); // its words as they come, at the bottom of the screen
            }
            Some(BrainEvent::LiveTranscript(t)) if t.is_final && !t.text.trim().is_empty() => {
                if t.role != "user" {
                    c.caption(&t.text);
                }
                let (who, last) = if t.role == "user" {
                    ("you", &mut said.0)
                } else {
                    ("kaarya", &mut said.1)
                };
                if *last != t.text {
                    output(format!("{who}: {}", t.text.trim()));
                    *last = t.text;
                }
            }
            Some(BrainEvent::Commands(_)) => pacer.acted(Instant::now()),
            Some(BrainEvent::TaskUpdated(t)) => {
                let id = t.task_id.to_string();
                if t.state == "active" {
                    if active.insert(id) {
                        // On screen too: the user sees what was understood
                        // and can correct it by just saying so.
                        c.caption(&format!("Doing: {}", t.title));
                        output(format!("working on: {}", t.title));
                    }
                } else if active.remove(&id) {
                    output(format!("task \"{}\": {}", t.title, t.state));
                }
            }
            Some(BrainEvent::Error(e)) => output(format!("brain: {}", e.message)),
            _ => {}
        }
        if c.stopped() {
            break Ok(());
        }
        if !on {
            continue;
        }
        let now = Instant::now();
        if (io.hush)() {
            io.out.flush();
        }
        io.out.tick();
        let speaking = io.out.busy();
        if speaking {
            quiet_until = now + ECHO_TAIL;
        }
        c.set_status(if speaking {
            Status::Speaking
        } else if !active.is_empty() {
            Status::Working
        } else {
            Status::Live
        });
        // The microphone, all the time; silence instead while the agent's
        // voice would be heard in it.
        let mut pcm = io.mic.read()?;
        if !io.duplex && now < quiet_until {
            pcm.fill(0);
        }
        c.send_audio(&pcm)?;
        // The screen: about one frame a second, and right after an action.
        if pacer.due(now, false) || now.duration_since(last_frame) >= frame_every {
            c.capture_once()?;
            pacer.captured(now);
            last_frame = now;
        }
        c.report_state()?;
    };
    io.mic.stop();
    io.out.flush();
    c.set_status(Status::Idle);
    let _ = c.live_stop();
    result
}

/// An audio output for tests and `--fake` runs: counts what it was given and
/// "plays" it in real time.
#[derive(Default)]
pub struct FakeOut {
    pub played: usize,
    pub flushes: u32,
    until: Option<Instant>,
}

impl AudioOut for FakeOut {
    fn play(&mut self, pcm: &[u8]) {
        self.played += pcm.len();
        let d = Duration::from_secs_f64(pcm.len() as f64 / 2.0 / crate::voice::RATE as f64);
        let from = self.until.filter(|u| *u > Instant::now()).unwrap_or_else(Instant::now);
        self.until = Some(from + d);
    }
    fn busy(&mut self) -> bool {
        self.until.is_some_and(|u| u > Instant::now())
    }
    fn flush(&mut self) {
        self.flushes += 1;
        self.until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes;
    use crate::media::{self, MediaKind};
    use crate::protocol::{SessionCreated, encode};
    use crate::session::ClientConfig;
    use crate::transport::{Incoming, MemTransport, mem_pair};
    use crate::voice::ToneMic;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::thread;

    /// What the fake brain got.
    #[derive(Default)]
    struct Seen {
        /// (bytes, loudest sample) of each microphone chunk, with when it arrived.
        audio: Vec<(Instant, usize, u16)>,
        frames: u32,
        texts: Vec<(String, Value)>,
    }

    /// A brain that answers session.create and live.start, then plays `script`:
    /// (after this long, send this).
    enum Send {
        Text(&'static str, Value),
        Voice(usize),
    }

    fn brain(
        mut t: MemTransport,
        start: Value,
        script: Vec<(u64, Send)>,
        seen: Arc<Mutex<Seen>>,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let mut script = script.into_iter().peekable();
            let mut live_at: Option<Instant> = None;
            let mut id = 10;
            loop {
                if let Some(t0) = live_at {
                    while script
                        .peek()
                        .is_some_and(|(ms, _)| t0.elapsed() >= Duration::from_millis(*ms))
                    {
                        id += 1;
                        match script.next().unwrap().1 {
                            Send::Text(kind, data) => t.send_text(encode(kind, Some("s"), 0.0, id, &data)).unwrap(),
                            Send::Voice(bytes) => t
                                .send_binary(media::encode(MediaKind::VoiceOut, 0.0, id as u32, &vec![1u8; bytes]))
                                .unwrap(),
                        }
                    }
                }
                match t.recv(Duration::from_millis(10)) {
                    Ok(Some(Incoming::Text(text))) => {
                        let v: Value = serde_json::from_str(&text).unwrap();
                        let kind = v["type"].as_str().unwrap().to_string();
                        if kind == "session.create" {
                            let created = SessionCreated {
                                session: "s".into(),
                                brain: "fake".into(),
                                provider: None,
                                decider: None,
                            };
                            t.send_text(encode("session.created", None, 0.0, 1, &created)).unwrap();
                        }
                        if kind == "live.start" {
                            t.send_text(encode("live.state", Some("s"), 0.0, 2, &start)).unwrap();
                            live_at = Some(Instant::now());
                        }
                        seen.lock().unwrap().texts.push((kind, v["data"].clone()));
                    }
                    Ok(Some(Incoming::Binary(b))) => {
                        let (kind, _, _, payload) = media::decode(&b).unwrap();
                        let mut s = seen.lock().unwrap();
                        match kind {
                            MediaKind::AudioIn => {
                                let peak = payload
                                    .chunks_exact(2)
                                    .map(|x| i16::from_le_bytes([x[0], x[1]]).unsigned_abs())
                                    .max()
                                    .unwrap_or(0);
                                s.audio.push((Instant::now(), payload.len(), peak));
                            }
                            MediaKind::ScreenFrame => s.frames += 1,
                            MediaKind::VoiceOut => {}
                        }
                    }
                    Ok(None) => {}
                    Ok(Some(Incoming::Closed)) | Err(_) => return,
                }
            }
        })
    }

    struct SharedOut(Rc<RefCell<FakeOut>>);
    impl AudioOut for SharedOut {
        fn play(&mut self, pcm: &[u8]) {
            self.0.borrow_mut().play(pcm)
        }
        fn busy(&mut self) -> bool {
            self.0.borrow_mut().busy()
        }
        fn flush(&mut self) {
            self.0.borrow_mut().flush()
        }
    }

    struct Ran {
        result: Result<(), String>,
        lines: Vec<String>,
        seen: Arc<Mutex<Seen>>,
        out: Rc<RefCell<FakeOut>>,
        live_from: Instant,
    }

    fn run(start: Value, script: Vec<(u64, Send)>, ms: u64, duplex: bool, hush_after: Option<u64>) -> Ran {
        let (client_end, brain_end) = mem_pair();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let handle = brain(brain_end, start, script, seen.clone());
        let mut cfg = ClientConfig::new("test");
        cfg.mode = crate::protocol::Mode::Drive;
        cfg.drive_consent = true;
        let mut c = Client::new(cfg, client_end, fakes::backends(None).0);
        c.set_live();
        c.start(Duration::from_secs(5)).unwrap();
        let out = Rc::new(RefCell::new(FakeOut::default()));
        let t0 = Instant::now();
        let mut io = LiveIo {
            mic: Box::new(ToneMic::new()),
            out: Box::new(SharedOut(out.clone())),
            hush: Box::new(move || hush_after.is_some_and(|h| t0.elapsed() >= Duration::from_millis(h))),
            keys: "Ctrl+Space".into(),
            duplex,
            speak: true,
            confirm: None,
        };
        let mut lines = Vec::new();
        let live_from = Instant::now();
        let result = live_loop(&mut c, &mut io, Some(Duration::from_millis(ms)), &mut |l| lines.push(l));
        drop(c);
        handle.join().unwrap();
        Ran {
            result,
            lines,
            seen,
            out,
            live_from,
        }
    }

    fn on() -> Value {
        json!({"on": true, "provider": "fake-live:fixture", "fps": 2.0, "audio_rate": 24000})
    }

    #[test]
    fn the_microphone_and_the_screen_stream_and_the_voice_plays() {
        let script = vec![
            (
                100,
                Send::Text(
                    "live.transcript",
                    json!({"role": "user", "text": "open notepad", "final": true}),
                ),
            ),
            (
                150,
                Send::Text(
                    "live.transcript",
                    json!({"role": "agent", "text": "Opening", "final": false}),
                ),
            ),
            (
                200,
                Send::Text(
                    "live.transcript",
                    json!({"role": "agent", "text": "Opening Notepad.", "final": true}),
                ),
            ),
        ];
        let r = run(on(), script, 1300, true, None);
        assert_eq!(r.result, Ok(()));
        let s = r.seen.lock().unwrap();
        let kinds: Vec<&str> = s.texts.iter().map(|(k, _)| k.as_str()).collect();
        assert!(
            kinds.contains(&"live.start") && kinds.last() == Some(&"live.stop"),
            "{kinds:?}"
        );
        let create = &s.texts.iter().find(|(k, _)| k == "session.create").unwrap().1;
        let caps = create["capabilities"].as_array().unwrap();
        assert!(
            caps.contains(&json!("live")) && caps.contains(&json!("voice.out")),
            "{caps:?}"
        );
        let start = &s.texts.iter().find(|(k, _)| k == "live.start").unwrap().1;
        assert_eq!(start["speak"], json!(true));
        // About a second of 24 kHz PCM16 in many chunks, never silenced (duplex).
        let bytes: usize = s.audio.iter().map(|a| a.1).sum();
        assert!((30_000..70_000).contains(&bytes), "{bytes}");
        assert!(s.audio.len() > 10 && s.audio.iter().filter(|a| a.1 > 0).all(|a| a.2 > 1000));
        // The first frame, then two a second (fps 2).
        assert!((3..=5).contains(&s.frames), "frames {}", s.frames);
        assert!(r.lines.iter().any(|l| l.contains("on with fake-live:fixture")));
        assert!(r.lines.contains(&"you: open notepad".to_string()));
        assert_eq!(
            r.lines.iter().filter(|l| l.starts_with("kaarya:")).count(),
            1,
            "{:?}",
            r.lines
        );
    }

    #[test]
    fn a_task_the_planner_works_on_is_reported_while_it_runs() {
        let script = vec![
            (
                100,
                Send::Text(
                    "task.updated",
                    json!({"task_id": 4, "state": "active", "title": "Open Notepad"}),
                ),
            ),
            (
                200,
                Send::Text(
                    "task.updated",
                    json!({"task_id": 4, "state": "active", "title": "Open Notepad"}),
                ),
            ),
            (
                400,
                Send::Text(
                    "task.updated",
                    json!({"task_id": 4, "state": "done", "title": "Open Notepad"}),
                ),
            ),
        ];
        let r = run(on(), script, 700, true, None);
        let about: Vec<&String> = r.lines.iter().filter(|l| l.contains("Open Notepad")).collect();
        assert_eq!(
            about,
            ["working on: Open Notepad", "task \"Open Notepad\": done"],
            "{:?}",
            r.lines
        );
    }

    #[test]
    fn half_duplex_sends_silence_while_the_agent_talks_and_just_after() {
        // 0.4 s of voice at 300 ms: the microphone is silent from about 300 to 1050 ms.
        let r = run(on(), vec![(300, Send::Voice(19_200))], 1700, false, None);
        assert_eq!(r.result, Ok(()));
        assert_eq!(r.out.borrow().played, 19_200);
        let s = r.seen.lock().unwrap();
        let at = |ms: u64| r.live_from + Duration::from_millis(ms);
        let loud = |from: u64, to: u64| {
            s.audio
                .iter()
                .filter(|a| a.0 >= at(from) && a.0 < at(to) && a.1 > 0)
                .map(|a| a.2)
                .max()
        };
        assert!(loud(0, 250).unwrap() > 1000, "open before the voice");
        assert_eq!(loud(450, 900), Some(0), "silence while it plays and in the echo tail");
        assert!(loud(1300, 1700).unwrap() > 1000, "open again afterwards");
    }

    #[test]
    fn the_talk_keys_or_the_user_talking_cut_the_voice_off() {
        // Held from 500 ms: three seconds of queued voice stop at once.
        let r = run(on(), vec![(200, Send::Voice(144_000))], 900, true, Some(500));
        assert!(r.out.borrow().flushes >= 1 && !r.out.borrow_mut().busy());
        // The model heard the user start talking.
        let script = vec![
            (200, Send::Voice(144_000)),
            (400, Send::Text("live.activity", json!({"who": "user", "active": true}))),
        ];
        let r = run(on(), script, 700, true, None);
        assert!(r.out.borrow().flushes >= 2, "once for the user, once at the end");
    }

    #[test]
    fn a_live_session_that_cannot_start_says_why() {
        let off = json!({"on": false, "provider": "gemini-live:gemini-4-live", "error": "ProviderError: no Gemini API key (set GEMINI_API_KEY)"});
        let r = run(off, vec![], 2000, false, None);
        assert_eq!(
            r.result,
            Err("live mode: ProviderError: no Gemini API key (set GEMINI_API_KEY)".into())
        );
        assert!(
            r.seen.lock().unwrap().audio.is_empty(),
            "no microphone without a live session"
        );
    }
}
