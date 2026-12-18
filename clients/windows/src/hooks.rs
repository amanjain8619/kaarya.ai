//! Low-level keyboard and mouse hook data to the core's user events, pure.
//! The real monitor (`win::monitor`) installs WH_KEYBOARD_LL and WH_MOUSE_LL
//! on a thread of its own and feeds these to the session: Esc twice stops
//! everything, other user input while the agent works takes over. It passes
//! every event on (CallNextHookEx) with one exception, in voice mode only:
//! the Space of the talk keys (Ctrl+Space, as on macOS) is kept from the app
//! in front, so holding them does not type spaces there ([`TalkKeys`]).
//!
//! The agent's own SendInput records carry `EVENT_TAG` in dwExtraInfo, so the
//! arbiter ignores them. Input injected by any other program has another tag
//! and counts as the user's, which is the safe side. Background mode posts
//! window messages that never pass through these hooks.

use kaarya_client_core::safety::{UserEvent, UserEventKind};

pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;

/// The talk keys for push to talk: Ctrl+Space, held. Pure state, fed every
/// keyboard event the low-level hook sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TalkKeys {
    left_ctrl: bool,
    right_ctrl: bool,
    held: bool,
    /// A Space went down while the talk keys were taken: its repeats and its
    /// key-up are kept from the app too, so the app never sees half a press.
    swallowing_space: bool,
}

impl TalkKeys {
    pub const fn new() -> TalkKeys {
        TalkKeys {
            left_ctrl: false,
            right_ctrl: false,
            held: false,
            swallowing_space: false,
        }
    }

    /// Whether the talk keys are held now.
    pub fn held(&self) -> bool {
        self.held
    }

    /// One keyboard event (`wparam` WM_KEY*, `vk` the virtual key). `agent`:
    /// the event carries the agent's own tag, so it never talks. `voice`:
    /// voice mode is on; otherwise nothing is held or swallowed. Returns true
    /// when the hook should keep the event from the app in front.
    pub fn on_key(&mut self, wparam: u32, vk: u32, agent: bool, voice: bool) -> bool {
        let down = matches!(wparam, WM_KEYDOWN | WM_SYSKEYDOWN);
        let up = matches!(wparam, WM_KEYUP | WM_SYSKEYUP);
        if (!down && !up) || agent {
            return false;
        }
        match vk {
            VK_LCONTROL | VK_RCONTROL | VK_CONTROL => {
                match vk {
                    VK_LCONTROL => self.left_ctrl = down,
                    VK_RCONTROL => self.right_ctrl = down,
                    _ => {
                        self.left_ctrl = down;
                        self.right_ctrl = down;
                    }
                }
                if !(self.left_ctrl || self.right_ctrl) {
                    self.held = false; // letting go of Ctrl ends the talk
                }
                false
            }
            VK_SPACE if down => {
                let ctrl = self.left_ctrl || self.right_ctrl;
                if voice && ctrl {
                    self.held = true;
                    self.swallowing_space = true;
                    true
                } else {
                    self.swallowing_space // a repeat after Ctrl went up: still ours
                }
            }
            VK_SPACE => {
                self.held = false;
                std::mem::take(&mut self.swallowing_space)
            }
            _ => false,
        }
    }
}

/// What a GetMessageW return value means for a message loop: a message to
/// dispatch (non-zero), WM_QUIT (0), or an error (-1). Treating -1 as a
/// message, as `BOOL::as_bool` does, spins the loop forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pumped {
    Message,
    Quit,
    Failed,
}

pub fn pumped(get_message: i32) -> Pumped {
    match get_message {
        0 => Pumped::Quit,
        -1 => Pumped::Failed,
        _ => Pumped::Message,
    }
}

/// When the hook thread dies, Esc twice can no longer be seen: the session
/// stops as if the user pressed it (fail-safe), and the run ends.
pub fn hooks_lost(t: f64) -> [UserEvent; 2] {
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    [esc(t), esc(t + 0.01)]
}

/// How long the session gets to stop after Esc twice before the hook thread
/// ends the client itself.
pub const ESC_GRACE_S: f64 = 4.0;

/// Esc twice as the hook thread itself sees it, with the session's own rule
/// (two user presses within a second; the agent's own keys never count).
/// `last` is the time of the user's last single Esc. True on the second.
///
/// Seen on a real PC: the session's thread was inside a call into another
/// app that did not come back, so it never read the keys, and Esc twice did
/// nothing. The hook thread keeps running then, and it is the one that sees
/// the keys first.
pub fn esc_twice(last: &mut Option<f64>, e: &UserEvent) -> bool {
    if e.tag == kaarya_client_core::safety::EVENT_TAG || e.kind != (UserEventKind::KeyDown { escape: true }) {
        return false;
    }
    if let Some(before) = *last
        && e.t - before >= 0.0
        && e.t - before <= 1.0
    {
        *last = None;
        return true;
    }
    *last = Some(e.t);
    false
}

/// Holding a key down makes Windows send its key-down again and again (auto
/// repeat), and a low-level hook sees each one as a new press. So holding
/// Esc for half a second looked like Esc twice and ended the run. True for
/// such a repeat of the user's Esc, which is then not an event at all.
/// `down` is when the user's Esc last went down (None once it is let go).
/// A repeat comes within REPEAT_S of the one before; a later press after a
/// key-up the hook never saw (a secure desktop) is a real press again, so
/// Esc twice can never be lost for good.
pub fn esc_repeat(down: &mut Option<f64>, wparam: u32, vk: u32, extra: usize, t: f64) -> bool {
    const REPEAT_S: f64 = 1.1;
    if vk != VK_ESCAPE || extra as i64 == kaarya_client_core::safety::EVENT_TAG {
        return false;
    }
    match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let repeat = down.is_some_and(|d| t - d >= 0.0 && t - d <= REPEAT_S);
            *down = Some(t);
            repeat
        }
        WM_KEYUP | WM_SYSKEYUP => {
            *down = None;
            false
        }
        _ => false,
    }
}

/// KBDLLHOOKSTRUCT fields to an event. `extra` is dwExtraInfo.
pub fn keyboard(wparam: u32, vk: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => UserEventKind::KeyDown {
            escape: vk == VK_ESCAPE,
        },
        WM_KEYUP | WM_SYSKEYUP => UserEventKind::KeyUp,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra as i64,
        t,
    })
}

/// MSLLHOOKSTRUCT fields to an event. `extra` is dwExtraInfo.
pub fn mouse(wparam: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_MOUSEMOVE => UserEventKind::MouseMove,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => UserEventKind::MouseDown,
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => UserEventKind::MouseUp,
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => UserEventKind::Scroll,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra as i64,
        t,
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn holding_esc_is_one_press_and_a_double_tap_is_two() {
        let own = kaarya_client_core::safety::EVENT_TAG as usize;
        let mut down = None;
        // Held: the first press counts, the auto-repeats do not.
        assert!(!esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, 0, 0.0));
        assert!(esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, 0, 0.5));
        assert!(esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, 0, 0.53));
        assert!(!esc_repeat(&mut down, WM_KEYUP, VK_ESCAPE, 0, 0.6));
        // Tapped twice: both presses count.
        assert!(!esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, 0, 1.0));
        assert!(!esc_repeat(&mut down, WM_KEYUP, VK_ESCAPE, 0, 1.05));
        assert!(!esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, 0, 1.2));
        // A key-up that was never seen does not swallow a later press.
        assert!(!esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, 0, 3.0));
        // Other keys and the agent's own Esc are never touched.
        assert!(!esc_repeat(&mut down, WM_KEYDOWN, 0x41, 0, 3.1));
        assert!(!esc_repeat(&mut down, WM_KEYDOWN, VK_ESCAPE, own, 3.2));
    }

    use super::*;
    use crate::keys::EXTRA_INFO;
    use kaarya_client_core::safety::{Decision, InputArbiter};

    #[test]
    fn the_hook_thread_sees_esc_twice_by_the_sessions_rule() {
        let esc = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, 0, t).unwrap();
        let mut last = None;
        assert!(!esc_twice(&mut last, &esc(0.0)));
        assert!(esc_twice(&mut last, &esc(0.4)), "the second within a second");
        assert!(!esc_twice(&mut last, &esc(0.5)), "a third starts over");
        assert!(!esc_twice(&mut last, &esc(2.0)), "too late: it starts over");
        assert!(esc_twice(&mut last, &esc(2.9)));
        // Other keys, key-ups and the agent's own Esc never count.
        let mut last = None;
        assert!(!esc_twice(&mut last, &keyboard(WM_KEYDOWN, 0x41, 0, 0.0).unwrap()));
        assert!(!esc_twice(&mut last, &keyboard(WM_KEYUP, VK_ESCAPE, 0, 0.1).unwrap()));
        let own = crate::keys::EXTRA_INFO;
        assert!(!esc_twice(
            &mut last,
            &keyboard(WM_KEYDOWN, VK_ESCAPE, own, 0.2).unwrap()
        ));
        assert!(!esc_twice(
            &mut last,
            &keyboard(WM_KEYDOWN, VK_ESCAPE, own, 0.3).unwrap()
        ));
        assert_eq!(last, None);
        const { assert!(ESC_GRACE_S >= 2.0) }; // a healthy session stops well within it
    }

    #[test]
    fn user_escape_twice_kills_and_agent_input_is_ignored() {
        let mut a = InputArbiter::new();
        let esc = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, 0, t).unwrap();
        assert_eq!(a.observe(esc(0.0), true), Decision::Interrupt);
        assert_eq!(a.observe(esc(0.4), true), Decision::KillAll);
        // The agent's own Esc (tagged) never counts toward Esc twice.
        let mut a = InputArbiter::new();
        let ours = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, EXTRA_INFO, t).unwrap();
        assert_eq!(a.observe(ours(0.0), true), Decision::Ignore);
        assert_eq!(a.observe(ours(0.1), true), Decision::Ignore);
        assert!(!a.kill.stopped());
    }

    #[test]
    fn ctrl_space_talks_only_in_voice_mode_and_keeps_its_space() {
        let mut k = TalkKeys::new();
        assert!(!k.on_key(WM_KEYDOWN, VK_LCONTROL, false, true));
        assert!(
            k.on_key(WM_KEYDOWN, VK_SPACE, false, true),
            "the Space is kept from the app"
        );
        assert!(k.held());
        assert!(k.on_key(WM_KEYDOWN, VK_SPACE, false, true), "auto-repeat too");
        assert!(k.on_key(WM_KEYUP, VK_SPACE, false, true), "and its key-up");
        assert!(!k.held(), "released");
        assert!(!k.on_key(WM_KEYUP, VK_LCONTROL, false, true));

        // Ctrl let go first: the talk ends there; the Space stays ours until it is up.
        let mut k = TalkKeys::new();
        k.on_key(WM_KEYDOWN, VK_RCONTROL, false, true);
        k.on_key(WM_KEYDOWN, VK_SPACE, false, true);
        k.on_key(WM_KEYUP, VK_RCONTROL, false, true);
        assert!(!k.held());
        assert!(k.on_key(WM_KEYDOWN, VK_SPACE, false, true), "repeat still swallowed");
        assert!(!k.held(), "but it does not talk without Ctrl");
        assert!(k.on_key(WM_KEYUP, VK_SPACE, false, true));
        assert!(
            !k.on_key(WM_KEYDOWN, VK_SPACE, false, true),
            "a plain Space later goes to the app"
        );
    }

    #[test]
    fn outside_voice_mode_and_for_agent_keys_nothing_talks_or_is_kept() {
        let mut k = TalkKeys::new();
        k.on_key(WM_KEYDOWN, VK_LCONTROL, false, false);
        assert!(
            !k.on_key(WM_KEYDOWN, VK_SPACE, false, false),
            "voice off: Ctrl+Space reaches the app"
        );
        assert!(!k.held());
        let mut k = TalkKeys::new();
        assert!(!k.on_key(WM_KEYDOWN, VK_LCONTROL, true, true));
        assert!(
            !k.on_key(WM_KEYDOWN, VK_SPACE, true, true),
            "the agent's own keys never talk"
        );
        assert!(!k.held());
        // Space without Ctrl, and both Ctrl keys: releasing one keeps the other.
        let mut k = TalkKeys::new();
        assert!(!k.on_key(WM_KEYDOWN, VK_SPACE, false, true));
        k.on_key(WM_KEYUP, VK_SPACE, false, true);
        k.on_key(WM_KEYDOWN, VK_LCONTROL, false, true);
        k.on_key(WM_KEYDOWN, VK_RCONTROL, false, true);
        k.on_key(WM_KEYDOWN, VK_SPACE, false, true);
        k.on_key(WM_KEYUP, VK_LCONTROL, false, true);
        assert!(k.held(), "right Ctrl still down");
        assert!(!k.on_key(0x0999, VK_SPACE, false, true), "unknown messages pass");
    }

    #[test]
    fn a_failed_message_loop_stops_instead_of_spinning() {
        assert_eq!(pumped(1), Pumped::Message);
        assert_eq!(pumped(0), Pumped::Quit);
        assert_eq!(pumped(-1), Pumped::Failed, "-1 is an error, not a message");
        let mut a = InputArbiter::new();
        let d: Vec<Decision> = hooks_lost(5.0).into_iter().map(|e| a.observe(e, false)).collect();
        assert_eq!(d.last(), Some(&Decision::KillAll), "losing the hooks stops the session");
    }

    #[test]
    fn user_clicks_take_over_and_unknown_messages_are_skipped() {
        let mut a = InputArbiter::new();
        assert_eq!(
            a.observe(mouse(WM_LBUTTONDOWN, 0, 1.0).unwrap(), true),
            Decision::Interrupt
        );
        assert_eq!(
            a.observe(mouse(WM_LBUTTONDOWN, EXTRA_INFO, 1.1).unwrap(), true),
            Decision::Ignore
        );
        assert_eq!(
            keyboard(WM_SYSKEYDOWN, 0x12, 0, 0.0).unwrap().kind,
            UserEventKind::KeyDown { escape: false }
        );
        assert_eq!(mouse(WM_MOUSEHWHEEL, 0, 0.0).unwrap().kind, UserEventKind::Scroll);
        assert!(mouse(0x0999, 0, 0.0).is_none());
        assert!(keyboard(0x0999, VK_ESCAPE, 0, 0.0).is_none());
    }
}
