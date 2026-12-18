//! Kaarya client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `kaarya-client-core`. This crate adds the Windows backends:
//!
//! - capture: Windows.Graphics.Capture. Full screen (the default): one
//!   monitor item. Private mode (opt-in): one item per top-level window of
//!   the bound process (pid plus creation time), composited on black; no
//!   window, no frame ([`frame`], [`winlist`], `win::capture`).
//! - accessibility: UI Automation, one cache request on the target's own
//!   windows; password fields are never read ([`uia`], `win::ax`).
//! - input: UIA patterns (Invoke, Toggle, Select, Value, SetFocus) for
//!   element lines and posted window messages for raw lines in background
//!   mode, never moving the pointer ([`background`]); SendInput tagged with
//!   EVENT_TAG only in drive mode, refused while a modifier is held ([`keys`]).
//! - user monitor: low-level keyboard and mouse hooks; Esc twice stops
//!   everything, user input takes over ([`hooks`], `win::monitor`).
//! - overlay: a click-through, capture-excluded window that shows drawing
//!   lines, the status pill and where a click lands (`win::overlay`; the
//!   rules are in the core's `overlay`).
//! - spoken replies (`--speak`): the Windows voice reads `say` lines and
//!   written answers; talking, taking over or Esc twice stops it (`win::speech`).
//! - drive consent: the person at the computer types DRIVE in the console
//!   before drive mode starts; there is no flag for it ([`consent`]).
//!
//! Everything that decides something is OS-neutral and tested on any OS.
//! The `win` module only calls the Windows APIs and is compiled on Windows
//! (checked from a Mac with `make check-windows`).

pub mod background;
pub mod consent;
pub mod frame;
pub mod hooks;
pub mod keys;
pub mod launch;
pub mod uia;
pub mod winlist;

#[cfg(windows)]
pub mod win;

use kaarya_client_core::fakes;
use kaarya_client_core::protocol::Mode;
use kaarya_client_core::runner::{self, Args, FAKE_TARGET, RunHooks};
use kaarya_client_core::voice::{self, VoiceIo};
use std::time::Duration;

pub const CLIENT_NAME: &str = "kaarya-windows/0.1";
/// The push-to-talk keys, as on macOS.
pub const TALK_KEYS: &str = "Ctrl+Space";

/// Shown before the first frame: what is shared, with whom, and how to stop.
pub fn disclosure(a: &Args) -> String {
    let what = match &a.private {
        Some(name) => format!("only the windows of {name} (Private mode)"),
        None => "your full screen (display 1)".into(),
    };
    format!(
        "Kaarya is sharing {what} with the brain at {} until this run ends. \
         Windows draws a yellow border around what is shared. Press Esc twice to stop everything. \
         Esc twice may not reach Kaarya while a window running as administrator has focus; \
         click another window first, or close this terminal to stop.{}",
        a.brain,
        if a.live {
            " Live mode: your microphone is on the whole time and, with your screen, streams to the live \
             model's provider until this run ends."
                .to_string()
        } else if a.voice {
            format!(
                " Voice mode: your microphone records only while you hold {TALK_KEYS}; \
                 the brain turns it into text and starts the task."
            )
        } else {
            String::new()
        }
    )
}

/// The binary: `--fake` runs the fake backends on any OS; otherwise the real
/// Windows backends (Windows only).
pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match runner::parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let print = |line: String| println!("{line}");
    let result = if a.fake && a.voice {
        // One scripted press with a test tone: the voice path without a microphone.
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        let io = VoiceIo {
            mic: Box::new(voice::ToneMic::new()),
            talk_held: voice::scripted_talk(Duration::from_millis(300), Duration::from_millis(1200)),
            pointer: Box::new(|| Some((640.0, 360.0))),
            keys: format!("{TALK_KEYS} (scripted in --fake)"),
            cue: Box::new(|cue| println!("(sound: {cue:?})")),
            // Nobody to ask in a fake run: say what would be asked, and allow it.
            confirm: Some(Box::new(|summary: &str| {
                println!("confirm (fake run, allowed): {summary}");
                true
            })),
        };
        runner::run_voice_with_output(CLIENT_NAME, &a, backends, RunHooks::fake(), io, Some(1), print)
    } else if a.fake && a.live {
        // Live mode with a test tone for a microphone and no speakers: the wire, for `--seconds`.
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        let a = Args {
            drive_consent: true, // a fake run posts nothing real
            ..a.clone()
        };
        let io = kaarya_client_core::live::LiveIo {
            mic: Box::new(voice::ToneMic::new()),
            out: Box::new(kaarya_client_core::live::FakeOut::default()),
            hush: Box::new(|| false),
            keys: format!("{TALK_KEYS} (not in --fake)"),
            duplex: true,
            speak: a.speak,
            confirm: None,
        };
        let budget = Some(Duration::from_secs(a.seconds));
        runner::run_live_with_output(CLIENT_NAME, &a, backends, RunHooks::fake(), io, budget, print)
    } else if a.fake {
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        // A scene with no window: drawing lines are parsed and counted.
        let scene = kaarya_client_core::overlay::SharedScene::default();
        let hooks = RunHooks {
            scene: Some(scene.clone()),
            // A fake run prints what it would say.
            speaker: a.speak.then(|| {
                Box::new(|text: Option<&str>| match text {
                    Some(t) => println!("(speaks: {t})"),
                    None => println!("(stops speaking)"),
                }) as kaarya_client_core::session::Speaker
            }),
            ..RunHooks::fake()
        };
        let result = runner::run_with_output(CLIENT_NAME, &a, backends, hooks, print);
        if let Ok(s) = scene.lock() {
            println!(
                "overlay: {} drawings, {} shapes to paint",
                s.drawings.len(),
                s.prims().len()
            );
        }
        result
    } else {
        eprintln!("{}", disclosure(&a));
        let mut a = a;
        if a.mode == Mode::Drive {
            // Asked before anything connects or is captured; see consent.rs.
            println!("{}", consent::notice(&a, TALK_KEYS));
            let asked = consent::ask(
                std::io::IsTerminal::is_terminal(&std::io::stdin()),
                || {
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line).map(|_| line)
                },
                &mut |line| println!("{line}"),
            );
            if let Err(e) = asked {
                return runner::exit_code(Err(e));
            }
            a.drive_consent = true;
        }
        real(&a, print)
    };
    runner::exit_code(result)
}

#[cfg(windows)]
fn real(a: &Args, output: impl FnMut(String)) -> Result<(), String> {
    win::init()?;
    let target = a.private.as_deref().map(win::find_target).transpose()?;
    let backends = win::backends(target)?;
    let monitor = win::monitor::Monitor::start()?;
    // The overlay: drawings, the status pill, where a click lands. Without
    // one (an old Windows, no desktop) the session runs as before.
    let scene = kaarya_client_core::overlay::SharedScene::default();
    let in_capture = std::env::var_os("KAARYA_OVERLAY_IN_CAPTURE").is_some();
    let overlay = match win::overlay::Overlay::start(scene.clone(), in_capture) {
        Ok(o) => {
            if !o.excluded && !in_capture {
                eprintln!("note: this Windows cannot hide the overlay from captures; the model will see its own marks");
            }
            Some(o)
        }
        Err(e) => {
            eprintln!("note: no on-screen overlay ({e})");
            None
        }
    };
    let hooks = RunHooks {
        // Unused without --private (full screen binds nothing).
        target: target.unwrap_or(FAKE_TARGET),
        // The session owns the monitor; the hooks come off when it ends.
        user_events: Box::new(move || monitor.drain()),
        scene: overlay.as_ref().map(|_| scene),
        // --speak: replies read aloud with the Windows voice.
        speaker: if a.speak {
            match win::speech::Voice::new() {
                Ok(voice) => Some(Box::new(move |text: Option<&str>| match text {
                    Some(t) => voice.say(t),
                    None => voice.stop(),
                })),
                Err(e) => {
                    eprintln!("note: replies will not be spoken ({e})");
                    None
                }
            }
        } else {
            None
        },
    };
    if a.live {
        // Live mode: the microphone stays open and the live model's voice
        // plays here. The talk keys cut its voice off, and allow a step.
        win::monitor::set_voice(true);
        let io = kaarya_client_core::live::LiveIo {
            mic: Box::new(win::mic::WasapiMic::new()),
            out: Box::new(win::speaker::WasapiOut::new()?),
            hush: Box::new(win::monitor::talk_held),
            keys: TALK_KEYS.into(),
            // Headphones: keep the microphone open while the agent talks.
            duplex: std::env::var_os("KAARYA_LIVE_DUPLEX").is_some(),
            // Without --speak its replies are written at the bottom of the screen only.
            speak: a.speak,
            confirm: {
                let mut tap = voice::tap_to_confirm(
                    Box::new(win::monitor::talk_held),
                    TALK_KEYS.into(),
                    Duration::from_secs(15),
                    Box::new(|line: String| println!("{line}")),
                );
                Some(Box::new(move |summary: &str| {
                    win::cue(voice::Cue::Confirm);
                    tap(summary)
                }))
            },
        };
        let result = runner::run_live_with_output(CLIENT_NAME, a, backends, hooks, io, None, output);
        win::monitor::set_voice(false);
        drop(overlay);
        return result;
    }
    if !a.voice {
        let result = runner::run_with_output(CLIENT_NAME, a, backends, hooks, output);
        // A typed guide answer is read after the task ends: leave it up a while.
        if a.mode == Mode::Guide && result.is_ok() {
            std::thread::sleep(Duration::from_secs(20));
        }
        drop(overlay);
        return result;
    }
    win::monitor::set_voice(true);
    let io = VoiceIo {
        mic: Box::new(win::mic::WasapiMic::new()),
        talk_held: Box::new(win::monitor::talk_held),
        pointer: Box::new(win::pointer),
        keys: TALK_KEYS.into(),
        cue: Box::new(win::cue),
        confirm: {
            // The console is often behind the app: a double beep says a tap is wanted.
            let mut tap = voice::tap_to_confirm(
                Box::new(win::monitor::talk_held),
                TALK_KEYS.into(),
                Duration::from_secs(15),
                Box::new(|line: String| println!("{line}")),
            );
            Some(Box::new(move |summary: &str| {
                win::cue(voice::Cue::Confirm);
                tap(summary)
            }))
        },
    };
    let result = runner::run_voice_with_output(CLIENT_NAME, a, backends, hooks, io, None, output);
    win::monitor::set_voice(false);
    drop(overlay);
    result
}

#[cfg(not(windows))]
fn real(_: &Args, _: impl FnMut(String)) -> Result<(), String> {
    let _ = RunHooks {
        target: FAKE_TARGET,
        user_events: Box::new(Vec::new),
        scene: None,
        speaker: None,
    };
    Err("the real Windows backends run on Windows only; use --fake here".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disclosure_names_what_is_shared() {
        let full = runner::parse_args(&["--fake".to_string()]).unwrap();
        assert!(disclosure(&full).contains("full screen"));
        assert!(disclosure(&full).contains("Esc twice"));
        assert!(
            disclosure(&full).contains("running as administrator has focus"),
            "the hooks' known gap is said"
        );
        let private = runner::parse_args(&["--private".to_string(), "notepad".to_string()]).unwrap();
        assert!(disclosure(&private).contains("only the windows of notepad"));
    }

    #[test]
    fn real_backends_say_where_they_run() {
        #[cfg(not(windows))]
        assert!(
            real(&runner::parse_args(&[]).unwrap(), |_| {})
                .unwrap_err()
                .contains("Windows only")
        );
    }
}
