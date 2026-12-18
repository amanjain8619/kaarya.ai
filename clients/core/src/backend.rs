//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
    /// Full-screen drive mode, when the person turned "click by name" on:
    /// the tree of the window that has the keyboard, with any of its app's
    /// windows above it (an open menu), top first, and the app it belongs
    /// to. Reads that one app and no other. None: no front window, the
    /// client's own window, or a client that cannot do this.
    fn front_tree(
        &mut self,
        _region: [f64; 4],
        _frame: [u32; 2],
    ) -> Result<Option<(TargetBinding, Vec<AxNode>)>, String> {
        Ok(None)
    }
    /// The element with keyboard focus, for the brain's safety gate: role and
    /// name (never its value), and the dialog around it. With a target, only
    /// when the focus is in that app instance. None: unknown.
    fn focus(&mut self, _target: Option<TargetBinding>) -> Option<Focused> {
        None
    }
}

/// What has keyboard focus (see [`Accessibility::focus`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Focused {
    pub role: String,
    pub title: String,
    pub context: Option<String>,
}

/// `Input::open` started the app, but its window is not in front: typed
/// text would go to another window. The session runs nothing else from that
/// batch. Seen on a real PC: Brave stayed behind the window that had the
/// keyboard, and the address typed next was sent as a chat message there.
pub const OPEN_NOT_FRONT: &str = "open_not_front";

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// `open "Name"` in drive mode: start the app the user's own launcher
    /// would (the Start menu on Windows) and bring it forward. Ok only once
    /// the app is the front window: the next lines type into it. Returns
    /// `observed.via`. Err `open_not_found` when nothing has that name, and
    /// `open_not_front` when it started but stayed behind another window.
    fn open(&mut self, _name: &str) -> Result<&'static str, String> {
        Err("bad_command: this client cannot open apps or folders yet".into())
    }
    /// The window that has the keyboard, as a short label ("Claude
    /// (claude)"), for client.state in full-screen drive mode: typed text
    /// goes there. None: unknown.
    fn front(&self) -> Option<String> {
        None
    }
    /// The open app windows, top first, each as a short label ("Inbox -
    /// Brave (brave)", with `[minimized]` where it applies), for
    /// client.state in full-screen drive mode: the planner then knows what
    /// is open behind the front window. Empty: unknown.
    fn windows(&self) -> Vec<String> {
        Vec::new()
    }
    /// The pointer in global pixels, for client.state; None: unknown.
    fn pointer(&self) -> Option<(f64, f64)> {
        None
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
}
