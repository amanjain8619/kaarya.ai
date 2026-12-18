//! The user-input monitor: WH_KEYBOARD_LL and WH_MOUSE_LL on a thread of its
//! own with a message loop. A copy of every event goes to the session through
//! a channel, via [`crate::hooks`]: Esc twice stops everything; other user
//! input while the agent works takes over. Every event is passed on
//! (CallNextHookEx) except, in voice mode, the Space of the talk keys
//! (Ctrl+Space), which [`crate::hooks::TalkKeys`] keeps from the app in front.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use kaarya_client_core::safety::UserEvent;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
};

use crate::hooks::{self, Pumped, TalkKeys};
use crate::keys::EXTRA_INFO;

static SINK: OnceLock<Mutex<Option<Sender<UserEvent>>>> = OnceLock::new();
/// Set when GetMessageW fails on the hook thread (the hooks are gone).
static LOST: AtomicBool = AtomicBool::new(false);
static CLOCK: OnceLock<Instant> = OnceLock::new();
/// Push to talk: the talk-key state, and whether voice mode is on.
static TALK: Mutex<TalkKeys> = Mutex::new(TalkKeys::new());
static VOICE: AtomicBool = AtomicBool::new(false);
/// The time of the user's last single Esc, for the watchdog below.
static LAST_ESC: Mutex<Option<f64>> = Mutex::new(None);
/// When the user's Esc went down, while it is held (for `hooks::esc_repeat`).
static ESC_DOWN: Mutex<Option<f64>> = Mutex::new(None);
static WATCHDOG: AtomicBool = AtomicBool::new(false);
/// When the session last read the events (milliseconds on this module's clock).
static DRAINED_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    (now() * 1000.0) as u64
}

/// Esc twice must end the run even when the session's thread is stuck (in a
/// call into another app that does not come back) and never reads the keys.
/// This thread still sees them. It gives the session a few seconds to read
/// them and stop the normal way; if the monitor is still alive after that
/// and the session has read nothing since the keys, it is not answering,
/// and the client ends here, after letting go of any key or button that is
/// still down (a `hold control` lasts across commands).
fn watchdog() {
    if WATCHDOG.swap(true, Ordering::SeqCst) {
        return;
    }
    let pressed = now_ms();
    let spawned = std::thread::Builder::new()
        .name("kaarya-esc-watchdog".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(hooks::ESC_GRACE_S));
            let running = SINK
                .get()
                .and_then(|s| s.lock().ok().map(|g| g.is_some()))
                .unwrap_or(false);
            let read = DRAINED_MS.load(Ordering::SeqCst) >= pressed;
            if running && !read {
                eprintln!("stopped: Esc pressed twice (the session was not answering, so the client ended itself)");
                // Whatever the agent held (`hold control`) is let go first, or
                // the user's next typing would turn into shortcuts.
                super::input::let_go_stuck();
                std::process::exit(3);
            }
            WATCHDOG.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        WATCHDOG.store(false, Ordering::SeqCst);
    }
}

/// Voice mode on or off. Off releases the talk keys and swallows nothing.
pub fn set_voice(on: bool) {
    VOICE.store(on, Ordering::SeqCst);
    if !on && let Ok(mut t) = TALK.lock() {
        *t = TalkKeys::new();
    }
}

/// Whether the talk keys (Ctrl+Space) are held right now.
pub fn talk_held() -> bool {
    TALK.lock().map(|t| t.held()).unwrap_or(false)
}

fn now() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn forward(e: Option<UserEvent>) {
    if let (Some(e), Some(sink)) = (e, SINK.get())
        && let Ok(guard) = sink.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(e);
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let t = now();
        // Auto-repeat of a held Esc is not a new press (it looked like Esc twice).
        let repeat = ESC_DOWN
            .lock()
            .map(|mut down| hooks::esc_repeat(&mut down, wparam.0 as u32, k.vkCode, k.dwExtraInfo, t))
            .unwrap_or(false);
        let event = if repeat {
            None
        } else {
            hooks::keyboard(wparam.0 as u32, k.vkCode, k.dwExtraInfo, t)
        };
        if let Some(e) = event.as_ref()
            && LAST_ESC
                .lock()
                .map(|mut last| hooks::esc_twice(&mut last, e))
                .unwrap_or(false)
        {
            watchdog();
        }
        forward(event);
        let voice = VOICE.load(Ordering::Relaxed);
        let keep = TALK
            .lock()
            .map(|mut t| t.on_key(wparam.0 as u32, k.vkCode, k.dwExtraInfo == EXTRA_INFO, voice))
            .unwrap_or(false);
        if keep {
            // Voice mode's talk keys: the Space never reaches the app in front.
            return LRESULT(1);
        }
    }
    // SAFETY: pass the event on; only the talk keys' Space is ever kept.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to an MSLLHOOKSTRUCT.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        forward(hooks::mouse(wparam.0 as u32, m.dwExtraInfo, now()));
    }
    // SAFETY: as above.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub struct Monitor {
    rx: Receiver<UserEvent>,
    thread: u32,
}

impl Monitor {
    /// Install both hooks. One monitor per process.
    pub fn start() -> Result<Monitor, String> {
        let (tx, rx) = channel();
        let sink = SINK.get_or_init(|| Mutex::new(None));
        *sink.lock().map_err(|_| "monitor: poisoned")? = Some(tx);
        now();
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        std::thread::Builder::new()
            .name("kaarya-input-monitor".into())
            .spawn(move || {
                // SAFETY: hooks are installed and removed on this thread, which
                // runs the message loop they need.
                unsafe {
                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                    let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                    let (kb, ms) = match (kb, ms) {
                        (Ok(kb), Ok(ms)) => (kb, ms),
                        (kb, ms) => {
                            if let Ok(h) = kb {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            if let Ok(h) = ms {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            let _ = ready_tx.send(Err("monitor: cannot install the low-level hooks".into()));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                    let mut msg = MSG::default();
                    loop {
                        match hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) {
                            Pumped::Message => {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            Pumped::Quit => break,
                            Pumped::Failed => {
                                // Never spin on -1: end the loop and stop the session.
                                LOST.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                }
            })
            .map_err(|e| format!("monitor: {e}"))?;
        let thread = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "monitor: hook thread did not start")??;
        Ok(Monitor { rx, thread })
    }

    /// Everything the user did since the last call. If the hook thread died,
    /// Esc twice can no longer be seen: report it as pressed (fail-safe).
    pub fn drain(&self) -> Vec<UserEvent> {
        DRAINED_MS.store(now_ms(), Ordering::SeqCst);
        let mut events: Vec<UserEvent> = self.rx.try_iter().collect();
        if LOST.swap(false, Ordering::SeqCst) {
            events.extend(hooks::hooks_lost(now()));
        }
        events
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if let Some(sink) = SINK.get()
            && let Ok(mut g) = sink.lock()
        {
            *g = None;
        }
        // SAFETY: ends the hook thread's message loop; it unhooks itself.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}
