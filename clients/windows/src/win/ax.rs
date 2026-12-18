//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! The focus report (`focus`) reads only the focused element's role and name
//! and, inside a dialog, the dialog's title and text: never a value. It uses
//! its own UIA client with short timeouts, so a hung app cannot stall the
//! session.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use kaarya_client_core::backend::{Accessibility, AxAction, Focused};
use kaarya_client_core::privacy::{AxNode, TargetBinding, WindowInfo};
use kaarya_client_core::protocol::AxElement;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_E_TIMEOUT, UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{BSTR, Interface};

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;
/// A read of another app's controls may not stall the session. Seen on a
/// real PC, twice: an app (a long YouTube page in Edge, then Excel) did not
/// answer the read, the session waited inside it, no command ran and Esc
/// twice was not seen. So the front window is read on a thread of its own
/// ([`FrontReader`]): the session waits FRONT_WAIT for it and goes on
/// without a list when it is not back. A read also stops asking the app
/// for more after TREE_BUDGET.
const TREE_BUDGET: Duration = Duration::from_millis(1000);
const FRONT_WAIT: Duration = Duration::from_millis(1200);

/// The same for the focus report: the session asks before a Return and with
/// every state report, so an app that does not answer it made the whole
/// client crawl. Seen on a real PC with Excel.
const FOCUS_WAIT: Duration = Duration::from_millis(700);

/// Each call a reader thread makes into another app gives up after this
/// (UI Automation's own timeout), so a reader is never stuck for good.
const READ_TIMEOUT_MS: u32 = 1500;
/// A reader whose last read has not come back after this is left to finish
/// on its own, and a new one takes its place. Seen on a real PC: one read of
/// a large Excel sheet never came back, and every later read and every focus
/// report waited behind it, so no button names were listed and each Enter
/// and each typed line in Word asked the user first.
const READER_STUCK: Duration = Duration::from_secs(4);
/// At most this many reader threads at once, stuck ones included: each one
/// still inside a read keeps asking the slow app, and more of them only
/// slow it down further. Past it a stuck reader is kept (it answers nothing).
const MAX_READERS: usize = 4;
static LIVE_READERS: AtomicUsize = AtomicUsize::new(0);

/// Counts a reader thread from its start until its end.
struct Live;
impl Live {
    fn new() -> Live {
        LIVE_READERS.fetch_add(1, Ordering::SeqCst);
        Live
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        LIVE_READERS.fetch_sub(1, Ordering::SeqCst);
    }
}

type FrontRead = Result<Option<(TargetBinding, Vec<AxNode>)>, String>;

/// What the session asks the reader thread, and what comes back.
enum Job {
    Front([f64; 4], [u32; 2]),
    Focus(Option<TargetBinding>),
}

enum Answer {
    Front(FrontRead),
    Focus(Option<Focused>),
}

/// A thread that reads other apps, and the session's end of it. The session
/// has two: one for the front window's controls and one for the focused
/// element, so a slow tree read never holds up a focus report. Each thread
/// has its own UIA client with short timeouts; when an app never answers,
/// only that thread waits, and after READER_STUCK a new thread replaces it.
struct FrontReader {
    jobs: Sender<Job>,
    done: Receiver<Answer>,
    /// When the read that has not come back was asked: nothing more is asked until it does.
    busy: Option<Instant>,
    /// The thread is gone (it could not start, or it ended).
    dead: bool,
}

impl FrontReader {
    fn start() -> FrontReader {
        let (jobs, todo) = channel::<Job>();
        let (answer, done) = channel::<Answer>();
        let (up, ready) = channel::<()>();
        let live = Live::new(); // dropped with the closure if the thread cannot start
        let _ = std::thread::Builder::new()
            .name("kaarya-front-reader".into())
            .spawn(move || {
                let _live = live;
                // SAFETY: COM for this thread, in the same multithreaded apartment as the session.
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let Ok(mut ax) = WinAx::new() else {
                    return;
                };
                ax.read_timeouts(READ_TIMEOUT_MS);
                let _ = up.send(());
                while let Ok(job) = todo.recv() {
                    let read = match job {
                        Job::Front(region, frame) => Answer::Front(ax.read_front(region, frame)),
                        Job::Focus(target) => Answer::Focus(ax.read_focus(target)),
                    };
                    if answer.send(read).is_err() {
                        break;
                    }
                }
            });
        // Its UIA client is made before the first question is timed (it
        // asks no app anything); a thread that could not start answers nothing.
        let dead = ready.recv_timeout(Duration::from_secs(3)).is_err();
        FrontReader {
            jobs,
            done,
            busy: None,
            dead,
        }
    }

    /// Gone, or inside a read that has not come back for READER_STUCK.
    fn stuck(&self) -> bool {
        self.dead || self.busy.is_some_and(|since| since.elapsed() > READER_STUCK)
    }

    /// The reader's answer to `job`, or None when it is not back within
    /// `wait` (or is still inside an earlier read: the app does not answer).
    fn ask(&mut self, job: Job, wait: Duration) -> Option<Answer> {
        if self.busy.is_some() {
            // An answer that came too late is thrown away: the screen has moved on.
            match self.done.try_recv() {
                Ok(_) => self.busy = None,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.dead = true;
                    return None;
                }
            }
        }
        if self.jobs.send(job).is_err() {
            self.dead = true;
            return None;
        }
        match self.done.recv_timeout(wait) {
            Ok(read) => Some(read),
            Err(_) => {
                self.busy = Some(Instant::now());
                None
            }
        }
    }
}
/// The reader in `slot`, started now if there is none or if the one there is stuck.
fn reader(slot: &mut Option<FrontReader>) -> &mut FrontReader {
    let replace = slot
        .as_ref()
        .is_some_and(|r| r.dead || (r.stuck() && LIVE_READERS.load(Ordering::SeqCst) < MAX_READERS));
    if replace {
        *slot = None; // its thread ends by itself once its read returns
    }
    slot.get_or_insert_with(FrontReader::start)
}

/// Bounds of a focus read: each UIA call to a hung app gives up after
/// FOCUS_TIMEOUT_MS, and the walk stops after FOCUS_BUDGET.
const FOCUS_TIMEOUT_MS: u32 = 300;
const FOCUS_BUDGET: Duration = Duration::from_millis(200);
const FOCUS_ANCESTORS: usize = 12;
const DIALOG_TEXTS: usize = 12;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

pub struct WinAx {
    uia: IUIAutomation,
    /// The same client when Windows has the newer interface: only it has timeouts.
    uia2: Option<IUIAutomation2>,
    /// When the tree read that is running has to be over.
    deadline: Option<Instant>,
    /// The front window's controls are read on a thread of its own (started at the first read).
    front: Option<FrontReader>,
    /// And the focused element on another one.
    focuser: Option<FrontReader>,
    /// For focus reports only: short connection and transaction timeouts.
    focus_uia: Option<IUIAutomation2>,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
}

impl WinAx {
    pub fn new() -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            // The newer client when Windows has it (Windows 8 and later): only it has timeouts.
            let uia2 = CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok();
            let uia: IUIAutomation = match uia2.as_ref().and_then(|u| u.cast::<IUIAutomation>().ok()) {
                Some(u) => u,
                None => CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?,
            };
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            // A second client for focus reads, with short timeouts (Windows 8+;
            // without it there is no focus report and Return keeps asking).
            let focus_uia = CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .ok()
                .filter(|u| {
                    u.SetConnectionTimeout(FOCUS_TIMEOUT_MS).is_ok()
                        && u.SetTransactionTimeout(FOCUS_TIMEOUT_MS).is_ok()
                });
            let ax = WinAx {
                uia,
                uia2,
                deadline: None,
                front: None,
                focuser: None,
                focus_uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
            };
            // Every call into another app gives up after READ_TIMEOUT_MS, on
            // the session's own client too (Private mode reads and acts on it).
            ax.read_timeouts(READ_TIMEOUT_MS);
            Ok(ax)
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && self.in_time()
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn in_time(&self) -> bool {
        self.deadline.is_none_or(|d| Instant::now() < d)
    }

    /// Short UIA timeouts for every call this client makes (a reader thread's own client).
    fn read_timeouts(&self, ms: u32) {
        if let Some(u) = &self.uia2 {
            // SAFETY: plain setters on this thread's own UIA client.
            unsafe {
                let _ = u.SetConnectionTimeout(ms);
                let _ = u.SetTransactionTimeout(ms);
            }
        }
    }

    /// A tree read starts (`reading`) or is over: its time budget.
    fn timeouts(&mut self, reading: bool) {
        self.deadline = reading.then(|| Instant::now() + TREE_BUDGET);
    }

    /// What has the keyboard, read on the calling thread.
    fn read_focus(&mut self, target: Option<TargetBinding>) -> Option<Focused> {
        let uia = self.focus_uia.as_ref()?;
        let started = Instant::now();
        let text = |r: windows::core::Result<BSTR>| r.map(|s| s.to_string()).unwrap_or_default();
        // SAFETY: reads on this thread's UIA client, each call bounded by the
        // timeouts set in `new`. Names and dialog text only, never a value.
        unsafe {
            let e = uia.GetFocusedElement().ok()?;
            let pid = e.CurrentProcessId().ok()? as u32;
            if let Some(t) = target
                && (pid != t.pid || probe::start_time(pid) != Some(t.start_time))
            {
                return None; // Private mode: another app has focus, nothing is read
            }
            let control_type = e.CurrentControlType().ok()?.0;
            let walker = uia.ControlViewWalker().ok()?;
            let root = uia.GetRootElement().ok()?;
            let is_root =
                |el: &IUIAutomationElement| uia.CompareElements(el, &root).map(|b| b.as_bool()).unwrap_or(true);
            let mut names = vec![text(e.CurrentName()), text(e.CurrentHelpText())];
            let mut context = None;
            let mut cur = e;
            for _ in 0..FOCUS_ANCESTORS {
                if started.elapsed() > FOCUS_BUDGET {
                    break;
                }
                let Ok(parent) = walker.GetParentElement(&cur) else {
                    break;
                };
                if is_root(&parent) {
                    break;
                }
                if context.is_none() && parent.CurrentControlType().map(|c| c.0).ok() == Some(uia::control::WINDOW) {
                    let nested = walker.GetParentElement(&parent).map(|p| !is_root(&p)).unwrap_or(false);
                    if uia::is_dialog_window(&text(parent.CurrentClassName()), nested) {
                        context =
                            uia::dialog_context(&text(parent.CurrentName()), &dialog_texts(&walker, &parent, started));
                    }
                }
                names.push(text(parent.CurrentName()));
                cur = parent;
            }
            Some(Focused {
                role: uia::role(control_type).into(),
                title: uia::focus_title(&names),
                context,
            })
        }
    }

    /// The front window's app and its controls, read on the calling thread.
    fn read_front(&mut self, region: [f64; 4], frame: [u32; 2]) -> FrontRead {
        // SAFETY: a plain query.
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        if front == 0 {
            return Ok(None);
        }
        // The app the front window belongs to (a Store app's own process,
        // not the frame host), as the window list names it.
        let windows = probe::windows();
        let Some(target) = windows.iter().find(|(h, _)| *h == front).map(|(_, w)| w.owner) else {
            return Ok(None);
        };
        if target.pid == std::process::id() {
            return Ok(None); // never this client's own window
        }
        // Its windows above the front one (an open menu) and the front one:
        // nothing that lies under it.
        self.timeouts(true);
        let nodes = self.read_windows(&windows, target, region, frame, Some(front));
        self.timeouts(false);
        Ok(Some((target, nodes?)))
    }

    /// Read `target`'s on-screen top-level windows, top first, into
    /// `self.last` and `self.store`. `stop_at`: that window is the last one
    /// read (none of the target's windows under it), and nothing is read
    /// when it is not one of them. No other process is read.
    fn read_windows(
        &mut self,
        windows: &[(isize, WindowInfo)],
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        stop_at: Option<isize>,
    ) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        let mut order: Vec<isize> = winlist::paint_order(windows, target)
            .into_iter()
            .rev()
            .map(|(h, _)| h)
            .collect();
        if let Some(stop) = stop_at {
            match order.iter().position(|h| *h == stop) {
                Some(i) => order.truncate(i + 1),
                None => order.clear(),
            }
        }
        for hwnd in order {
            if !self.in_time() {
                break; // the app answers too slowly: what is left is not listed
            }
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

/// Names of Text elements up to two levels under a dialog window.
fn dialog_texts(walker: &IUIAutomationTreeWalker, window: &IUIAutomationElement, started: Instant) -> Vec<String> {
    let mut out = Vec::new();
    let mut level = vec![window.clone()];
    for _ in 0..2 {
        let mut next = Vec::new();
        for parent in &level {
            // SAFETY: tree walks on live elements, bounded by the client's timeouts.
            let mut child = unsafe { walker.GetFirstChildElement(parent) }.ok();
            while let Some(c) = child {
                if out.len() >= DIALOG_TEXTS || started.elapsed() > FOCUS_BUDGET {
                    return out;
                }
                // SAFETY: as above.
                unsafe {
                    if c.CurrentControlType().map(|t| t.0).ok() == Some(uia::control::TEXT)
                        && let Ok(n) = c.CurrentName()
                    {
                        out.push(n.to_string());
                    }
                    child = walker.GetNextSiblingElement(&c).ok();
                }
                next.push(c);
            }
        }
        level = next;
    }
    out
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn focus(&mut self, target: Option<TargetBinding>) -> Option<Focused> {
        // On the reader's thread: an app that does not answer costs FOCUS_WAIT
        // once, and no report (the gate then asks before a Return).
        match reader(&mut self.focuser).ask(Job::Focus(target), FOCUS_WAIT) {
            Some(Answer::Focus(focused)) => focused,
            _ => None,
        }
    }

    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        let windows = probe::windows();
        self.timeouts(true);
        let nodes = self.read_windows(&windows, target, region, frame, None);
        self.timeouts(false);
        nodes
    }

    fn front_tree(
        &mut self,
        region: [f64; 4],
        frame: [u32; 2],
    ) -> Result<Option<(TargetBinding, Vec<AxNode>)>, String> {
        // On the reader's thread, never on the session's: an app that does
        // not answer costs FRONT_WAIT once and then nothing.
        match reader(&mut self.front).ask(Job::Front(region, frame), FRONT_WAIT) {
            Some(Answer::Front(read)) => read,
            _ => Ok(None),
        }
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref())?;
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        // A press that opens a modal dialog (Save As, "Delete?") often does not
        // return until the dialog closes: the timeout means it was sent, and
        // saying it failed would make the brain press again.
        .or_else(|e| {
            if e.code().0 as u32 == UIA_E_TIMEOUT {
                eprintln!("uia: the app did not confirm the {} in time (it was sent)", act.via());
                Ok(())
            } else {
                Err(e)
            }
        })
        .map_err(err("act"))?;
        Ok(act.via())
    }
}
