//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::Duration;

use kaarya_client_core::fakes::{self, FakeHandles};
use kaarya_client_core::media;
use kaarya_client_core::privacy::{AxNode, CaptureScope, TargetBinding};
use kaarya_client_core::protocol::*;
use kaarya_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use kaarya_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use kaarya_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, _, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("kaarya-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode {
        role: "button".into(),
        title: Some(title.into()),
        enabled,
        owner: Some(APP),
        rect,
        ..Default::default()
    }
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        r[0]["observed"]["planned"],
        json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"])
    );
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    // Keys and text have no place on a screenshot: one that is no longer kept does not stop them.
    let late = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "k1", "line": "press return", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "k2", "line": "type \"x\"", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "k3", "line": "scroll 640 360 0 120", "frame_seq": 99, "mode": "dry-run"},
        ]),
    );
    assert_eq!(late[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(late[1]["observed"]["planned"], json!(["unicode 1 chars"]));
    assert_eq!(
        late[2]["error"],
        json!("no_frame_mapping"),
        "a place still needs its screenshot"
    );
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_never_read_other_apps() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "q1", "app": null, "elements": []})
    );
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([
        button("Search", [600, 300, 80, 30], true),
        button("Later", [100, 100, 80, 30], false),
    ]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
            {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]),
    );
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": [], "released": []})
    );
    assert!(c.stopped());
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn guide_mode_refuses_every_acting_command_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let el = json!({"table": "t1", "n": 1});
    // A brain (buggy or compromised) sending acting lines in guide: every one refused here.
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "press return", "frame_seq": 1},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c5", "line": "focus #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c6", "line": "scroll 10 10 0 3", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c7", "line": "say \"It is the blue button\"", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    for res in &r[..6] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    assert_eq!(r[6]["observed"]["via"], json!("noop"), "say is not input");
    assert!(h.posted.borrow().is_empty(), "nothing posted in guide");
    assert!(h.acted.borrow().is_empty(), "no accessibility action in guide");
}

#[test]
fn session_create_carries_the_platform() {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
    let mut c = Client::new(
        ClientConfig::new("kaarya-windows/0.1"),
        client_end,
        fakes::backends(None).0,
    );
    c.start(Duration::from_secs(1)).unwrap();
    assert_eq!(brain.expect("session.create")["platform"], json!("windows"));
    let (_, mut brain2) = {
        let (client_end, brain_end) = mem_pair();
        let mut b = Brain(brain_end);
        b.say("session.created", json!({"session": "s_2", "brain": "kaarya/0.2"}));
        let mut c = Client::new(
            ClientConfig::new("kaarya-test/0.1"),
            client_end,
            fakes::backends(None).0,
        );
        c.start(Duration::from_secs(1)).unwrap();
        (c, b)
    };
    assert_eq!(
        brain2.expect("session.create").get("platform"),
        None,
        "absent means macos"
    );
}

fn drive_session() -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new("kaarya-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, handles)
}

fn cmd(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"})
}

/// A monitor that hands out one batch of user events per poll, in order.
fn monitor(polls: Vec<Vec<UserEvent>>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut polls = polls.into_iter();
    Box::new(move || polls.next().unwrap_or_default())
}

const CLICK: UserEvent = UserEvent {
    kind: UserEventKind::MouseDown,
    tag: 0,
    t: 1.0,
};

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn escape_twice_releases_what_the_agent_holds() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(h.held.borrow().names(), ["control", "mouse_left"]);
    c.on_user_event(esc(1.0)).unwrap();
    // The first Esc while the agent holds keys is already a takeover: it lets go.
    let first = brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"));
    assert_eq!(first["released"], json!(["control", "mouse_left"]));
    assert_eq!(c.on_user_event(esc(1.3)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(h.held.borrow().is_empty());
    let posted = h.posted.borrow();
    let tail: Vec<String> = posted.iter().rev().take(2).map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        tail,
        ["key_up control", "mouse_up left"],
        "button up, then the key, actually posted"
    );
}

#[test]
fn a_stop_mid_drag_lets_go_where_the_button_went_down() {
    // Esc twice, a takeover or exit while the agent drags: letting go over
    // whatever the pointer was dragged onto would fire it.
    let lines = ["move 10 72", "hold mouse", "move 640 360"];
    for stop in ["esc", "exit"] {
        let (mut c, mut brain, h) = drive_session();
        let batch: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| cmd(&format!("c{i}"), l))
            .collect();
        let r = command(&mut brain, &mut c, json!(batch));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        let down = h.posted.borrow()[0].1.to_string(); // the move before the button went down
        if stop == "esc" {
            c.on_user_event(esc(1.0)).unwrap();
        } else {
            drop(c);
        }
        let posted = h.posted.borrow();
        let tail: Vec<String> = posted.iter().rev().take(2).rev().map(|(_, e)| e.to_string()).collect();
        assert_eq!(tail, [down.as_str(), "mouse_up left"], "{stop}");
        assert!(h.held.borrow().is_empty());
    }
    // The brain's own `release all` ends the drag where the pointer is.
    let (mut c, mut brain, h) = drive_session();
    let mut batch: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| cmd(&format!("c{i}"), l))
        .collect();
    batch.push(cmd("c9", "release all"));
    command(&mut brain, &mut c, json!(batch));
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(posted.len(), 4, "{posted:?}"); // no move back
    assert_eq!(posted[3], "mouse_up left");
}

#[test]
fn takeover_fires_while_a_batch_runs_and_the_rest_never_runs() {
    let (mut c, mut brain, h) = drive_session();
    // Nothing before c1; the user clicks before c2.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "press a"), cmd("c3", "press b")]}),
    );
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        nack,
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(results[0]["ok"], json!(true));
    for r in &results[1..] {
        assert_eq!(r["error"], json!("bad_command: interrupted by the user"));
    }
    let keys: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        keys,
        ["key_down shift", "key_up shift"],
        "c2 and c3 never posted, shift let go"
    );
}

#[test]
fn escape_twice_mid_batch_stops_before_the_next_command_in_any_mode() {
    // Background: takeover is off, Esc twice still stops the batch at once.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![esc(1.0), esc(1.2)]]));
    let bg = |id: &str, n: u32| json!({"cmd_id": id, "line": format!("click {n} {n}"), "frame_seq": 1, "mode": "background"});
    brain.say(
        "computer.commands",
        json!({"cmds": [bg("c1", 10), bg("c2", 20), bg("c3", 30)]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only c1's move, down and up");
    // Every later batch is refused.
    let r = command(&mut brain, &mut c, json!([bg("c4", 40)]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
    assert_eq!(h.posted.borrow().len(), 3);
}

#[test]
fn the_runner_loop_sees_takeover_while_the_agent_holds_a_key() {
    // Between brain messages nothing is in flight; a held key still makes the agent busy.
    let (mut c, mut brain, h) = drive_session();
    command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(brain.expect("computer.input.nack")["released"], json!(["control"]));
    assert!(h.held.borrow().is_empty());
    // Nothing held, nothing in flight: a click is the user's own business.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn background_mode_never_takes_over_but_esc_twice_still_stops() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK], vec![CLICK]]));
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "click 10 10"), bg("c2", "click 20 20")]),
    );
    assert!(
        r.iter().all(|r| r["ok"] == json!(true)),
        "the user keeps working elsewhere: {r:?}"
    );
    assert_eq!(h.posted.borrow().len(), 6);
    c.set_user_monitor(monitor(vec![vec![esc(2.0), esc(2.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
}

#[test]
fn a_failed_post_releases_and_so_do_release_all_and_exit() {
    let (mut c, mut brain, h) = drive_session();
    // Windows cuts the post short after the first event of `press control+c`.
    *h.fail_after.borrow_mut() = Some(1);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press control+c")]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty(), "control was let go");
    assert!(
        h.released.borrow().contains(&vec!["control".to_string()]),
        "{:?}",
        h.released.borrow()
    );
    assert_eq!(h.posted.borrow().last().unwrap().1.to_string(), "key_up control");
    // `release all` lets go of everything.
    command(&mut brain, &mut c, json!([cmd("c2", "hold shift")]));
    let r = command(&mut brain, &mut c, json!([cmd("c3", "release all")]));
    assert_eq!(r[0]["observed"]["released"], json!(["shift"]));
    // Exit (or an error unwinding the client) lets go too.
    command(&mut brain, &mut c, json!([cmd("c4", "hold option")]));
    drop(c);
    assert_eq!(h.released.borrow().last().unwrap(), &vec!["option".to_string()]);
    assert!(h.held.borrow().is_empty());
}

#[test]
fn open_is_planned_in_dry_run_and_never_leaves_the_target() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": mode}]);
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["open"]}));
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, open("Notepad", "background"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    let r = command(&mut brain, &mut c, open("fixtureapp.exe", "background"));
    assert_eq!(
        r[0]["error"],
        json!("bad_command: this client opens apps in drive mode only")
    );
    assert!(h.posted.borrow().is_empty() && h.opened.borrow().is_empty());
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn the_focus_report_names_what_return_would_press_and_which_command_had_run() {
    use kaarya_client_core::backend::Focused;
    // What made every Return on Windows ask the user: no focus report at all.
    let (mut c, mut brain, h) = drive_session();
    *h.focus.borrow_mut() = Some(Focused {
        role: "field".into(),
        title: "  Address and search bar ".into(),
        context: Some("   ".into()),
    });
    command(&mut brain, &mut c, json!([cmd("c1", "hold shift")]));
    assert!(c.report_state().unwrap());
    let state = brain.expect("client.state");
    assert_eq!(
        state["ax_focus"],
        json!({"role": "field", "title": "Address and search bar", "after_cmd": "c1"}),
        "trimmed, an empty dialog left out, no value"
    );
    assert_eq!(state["held"], json!(["shift"]));
    assert_eq!(state["drive_consent"], json!(true));
    assert_eq!(state.get("front_window"), None, "unknown: left out");
    assert_eq!(state.get("open_windows"), None, "unknown: left out");
    assert_eq!(*h.focus_reads.borrow(), [None], "full screen: whatever has focus");
    // At most every STATE_EVERY.
    assert!(!c.report_state().unwrap());
    assert!(brain.idle());
    std::thread::sleep(kaarya_client_core::session::STATE_EVERY);
    // Unknown focus: the report goes without ax_focus (the brain then asks).
    // Drive mode on the whole screen names the window that has the keyboard,
    // clipped: typed text goes there.
    *h.focus.borrow_mut() = None;
    *h.front.borrow_mut() = Some(format!("  Claude (claude){}", "x".repeat(300)));
    // And the open windows, top first: ten at most, each clipped.
    *h.windows.borrow_mut() = (0..14)
        .map(|i| format!("Window {i} - {} (brave)", "y".repeat(200)))
        .collect();
    assert!(c.report_state().unwrap());
    let state = brain.expect("client.state");
    assert_eq!(state.get("ax_focus"), None);
    let open = state["open_windows"].as_array().unwrap();
    assert_eq!(open.len(), 10);
    assert!(open[0].as_str().unwrap().starts_with("Window 0 - "));
    assert!(open.iter().all(|w| w.as_str().unwrap().chars().count() == 96));
    let front = state["front_window"].as_str().unwrap();
    assert!(
        front.starts_with("Claude (claude)") && front.chars().count() == 96,
        "{front:?}"
    );
}

#[test]
fn private_mode_reads_focus_only_in_the_target_and_dry_run_reports_nothing() {
    use kaarya_client_core::backend::Focused;
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    *h.focus.borrow_mut() = Some(Focused {
        role: "button".into(),
        title: "OK".into(),
        context: Some("Delete Report 12? This cannot be undone.".into()),
    });
    *h.front.borrow_mut() = Some("Inbox - Mail (mail)".into());
    *h.windows.borrow_mut() = vec!["Inbox - Mail (mail)".into()];
    assert!(c.report_state().unwrap());
    let state = brain.expect("client.state");
    assert_eq!(
        state["ax_focus"]["context"],
        json!("Delete Report 12? This cannot be undone.")
    );
    assert_eq!(state["ax_focus"].get("after_cmd"), None, "no command has run");
    assert_eq!(state["frontmost_app"], Value::Null);
    assert_eq!(
        state.get("front_window"),
        None,
        "Private: another app's name stays here"
    );
    assert_eq!(state.get("open_windows"), None, "Private: so do the other windows");
    assert_eq!(*h.focus_reads.borrow(), [Some(APP)]);

    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(!c.report_state().unwrap());
    assert!(brain.idle() && h.focus_reads.borrow().is_empty());
}

#[test]
fn drawing_lines_go_to_the_overlay_in_every_mode_and_never_post_input() {
    use kaarya_client_core::overlay::{Prim, Scene, Status};
    use std::sync::{Arc, Mutex};
    for mode in [Mode::Guide, Mode::DryRun, Mode::Drive] {
        let (client_end, brain_end) = mem_pair();
        let (backends, h) = fakes::backends(None);
        let mut cfg = ClientConfig::new("kaarya-test/0.1");
        cfg.mode = mode;
        cfg.drive_consent = mode == Mode::Drive;
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
        let mut c = Client::new(cfg, client_end, backends);
        let scene = Arc::new(Mutex::new(Scene::default()));
        c.set_scene(scene.clone());
        c.start(Duration::from_secs(1)).unwrap();
        let create = brain.expect("session.create");
        assert!(
            create["capabilities"].as_array().unwrap().contains(&json!("draw")),
            "{create}"
        );
        assert!(c.capture_once().unwrap());
        while !brain.idle() {}
        let m = mode.as_str();
        let r = command(
            &mut brain,
            &mut c,
            json!([
                {"cmd_id": "c1", "line": "answer \"1. Open File\\n2. Click Save\"", "frame_seq": 1, "mode": m},
                {"cmd_id": "c2", "line": "point 640 360 \"File menu\"", "frame_seq": 1, "mode": m},
                {"cmd_id": "c3", "line": "box 10 10 100 40 \"Here\" color=red keep", "frame_seq": 1, "mode": m},
                {"cmd_id": "c4", "line": "box 10 10 100", "frame_seq": 1, "mode": m},
                {"cmd_id": "c5", "line": "box #4", "frame_seq": 1, "mode": m},
            ]),
        );
        for ok in &r[..3] {
            assert_eq!(ok["observed"]["via"], json!("overlay"), "{mode:?} {r:?}");
        }
        assert!(r[3]["error"].as_str().unwrap().starts_with("bad_command"), "{r:?}");
        assert_eq!(r[4]["error"], json!("stale_target"), "no table names #4");
        assert!(h.posted.borrow().is_empty(), "drawing never posts input");
        let s = scene.lock().unwrap();
        assert_eq!(s.drawings.len(), 2);
        // The fake frame is 1280x720 of a 1280x720 display: pixel centres.
        assert!(
            s.prims()
                .iter()
                .any(|p| matches!(p, Prim::Disc { x, y, .. } if *x == 640.5 && *y == 360.5))
        );
        assert_eq!(s.status(), Status::Idle, "drawing alone is not working");
    }
}

#[test]
fn without_an_overlay_drawing_lines_are_acknowledged_as_no_input() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "circle 640 360 40", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "clear", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "point 640 360 \"x\"", "frame_seq": 1, "mode": "dry-run"},
        ]),
    );
    for ok in &r {
        assert_eq!(ok["observed"]["via"], json!("noop"), "{r:?}");
    }
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn a_click_rings_on_the_overlay_and_a_confirmation_shows_on_the_pill() {
    use kaarya_client_core::overlay::{Prim, Scene, Status};
    use std::sync::{Arc, Mutex};
    let (client_end, brain_end) = mem_pair();
    let (backends, _) = fakes::backends(None);
    let mut cfg = ClientConfig::new("kaarya-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    let scene = Arc::new(Mutex::new(Scene::default()));
    c.set_scene(scene.clone());
    let seen = scene.clone();
    let during = Arc::new(Mutex::new(None));
    let during2 = during.clone();
    c.set_confirmer(Box::new(move |_| {
        *during2.lock().unwrap() = Some(seen.lock().unwrap().status());
        true
    }));
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    command(&mut brain, &mut c, json!([cmd("c1", "click 100 200")]));
    {
        let s = scene.lock().unwrap();
        assert_eq!(s.status(), Status::Working);
        assert!(
            s.prims()
                .iter()
                .any(|p| matches!(p, Prim::Ellipse { rect, .. } if rect[0] == 100.5 - 18.0 && rect[1] == 200.5 - 18.0)),
            "{:?}",
            s.prims()
        );
    }
    brain.say(
        "confirm.request",
        json!({"confirm_id": "q1", "summary": "press return", "countdown_s": 15.0}),
    );
    c.pump(T).unwrap();
    assert_eq!(*during.lock().unwrap(), Some(Status::Confirm));
    assert_eq!(scene.lock().unwrap().status(), Status::Working);
}

#[test]
fn replies_are_spoken_and_the_user_stops_them() {
    use std::sync::{Arc, Mutex};
    let (client_end, brain_end) = mem_pair();
    let (backends, _) = fakes::backends(None);
    let mut cfg = ClientConfig::new("kaarya-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    let heard = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let h2 = heard.clone();
    c.set_speaker(Box::new(move |t| h2.lock().unwrap().push(t.map(str::to_string))));
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    // A say line, and a written answer (read without its markdown marks; no overlay needed).
    brain.say("say", json!({"text": "Opening Chrome now."}));
    c.pump(T).unwrap();
    command(
        &mut brain,
        &mut c,
        json!([
            cmd("c1", "answer \"## Save\\n1. Open **File**\\n2. Click `Save`\""),
            cmd("c2", "hold shift")
        ]),
    );
    assert_eq!(
        *heard.lock().unwrap(),
        [
            Some("Opening Chrome now.".to_string()),
            Some("Save\n1. Open File\n2. Click Save".to_string())
        ]
    );
    // The user takes over (the agent holds a key): it stops talking at once.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(heard.lock().unwrap().last(), Some(&None));
    // Esc twice: stopped, and nothing is spoken afterwards.
    c.set_user_monitor(monitor(vec![vec![esc(5.0), esc(5.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    let n = heard.lock().unwrap().len();
    brain.say("say", json!({"text": "more"}));
    c.pump(T).unwrap();
    assert_eq!(heard.lock().unwrap().len(), n);
}

#[test]
fn nothing_is_typed_after_an_open_that_left_the_app_behind() {
    // Seen on a real PC: `open "Brave"` came back ok while another window
    // kept the keyboard, and the address and Return that followed were sent
    // as a chat message in that window.
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([
            cmd("c1", "open \"Behind\""),
            cmd("c2", "press ctrl+l"),
            cmd("c3", "type \"youtube.com\""),
            cmd("c4", "press return"),
        ]),
    );
    assert_eq!(r.len(), 4);
    assert!(r[0]["error"].as_str().unwrap().starts_with("open_not_front"), "{r:?}");
    for later in &r[1..] {
        assert_eq!(later["ok"], json!(false));
        assert!(later["error"].as_str().unwrap().contains("not in front"), "{r:?}");
    }
    assert!(h.posted.borrow().is_empty(), "not one key reached the other window");
    // The next batch runs as usual.
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c5", "open \"Brave\""), cmd("c6", "type \"x\"")]),
    );
    assert!(r[0]["ok"] == json!(true) && r[1]["ok"] == json!(true), "{r:?}");
}

#[test]
fn open_starts_an_app_in_drive_mode_only() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "open \"Brave\""), cmd("c2", "open \"Missing\"")]),
    );
    assert_eq!(r[0]["observed"], json!({"via": "noop", "open": "app"}));
    assert_eq!(r[1]["error"], json!("open_not_found"));
    assert_eq!(*h.opened.borrow(), ["Brave"]);
    assert!(h.posted.borrow().is_empty(), "no keys or clicks");
    // Background (Private) mode never brings another app in front.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "open \"Brave\""), bg("c2", "open \"FixtureApp\"")]),
    );
    assert_eq!(r[0]["error"], json!("off_target_app"));
    assert!(r[1]["error"].as_str().unwrap().starts_with("bad_command"), "{r:?}");
    assert!(h.opened.borrow().is_empty());
}

/// "Click by name": in full-screen drive mode the brain may ask for the
/// controls of the window in front. Nothing is read unless the person turned
/// it on, and then only the front app, and only what a click can reach.
#[test]
fn click_by_name_lists_the_front_window_only_when_turned_on() {
    let node = |role: &str, title: &str, rect: [i64; 4], children: Vec<AxNode>| AxNode {
        role: role.into(),
        title: Some(title.into()),
        enabled: true,
        owner: Some(APP),
        rect,
        children,
        ..Default::default()
    };
    for on in [false, true] {
        let (client_end, brain_end) = mem_pair();
        let (backends, h) = fakes::backends(None);
        let mut cfg = ClientConfig::new("kaarya-windows/0.1");
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        cfg.front_elements = on;
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s_1", "brain": "kaarya/0.2"}));
        let mut c = Client::new(cfg, client_end, backends);
        c.start(Duration::from_secs(1)).unwrap();
        brain.expect("session.create");
        // Top first: an open menu, then the window it belongs to (the left half of the screen).
        h.tree.borrow_mut().extend([
            node(
                "window",
                "menu",
                [100, 100, 200, 300],
                vec![node("menuitem", "Copy", [110, 110, 180, 30], vec![])],
            ),
            node(
                "window",
                "Mail",
                [0, 0, 640, 720],
                vec![
                    node("button", "Send", [300, 40, 80, 30], vec![]),
                    node("button", "Under the menu", [120, 150, 60, 20], vec![]),
                    node("link", "Scrolled out of the window", [700, 300, 80, 30], vec![]),
                    node("link", "Below the screen", [300, 900, 80, 30], vec![]),
                ],
            ),
        ]);
        // Before any frame there is nothing to place the elements in.
        brain.say("ax.query", json!({"query_id": "q0"}));
        c.pump(T).unwrap();
        assert_eq!(brain.expect("ax.result")["elements"], json!([]));
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect("media.frame.meta");
        assert!(brain.idle(), "tables are never pushed: the brain asks");

        // The client's own window is in front (or none): nothing is read.
        brain.say("ax.query", json!({"query_id": "q1"}));
        c.pump(T).unwrap();
        assert_eq!(brain.expect("ax.result")["elements"], json!([]));
        assert!(h.ax_reads.borrow().is_empty());

        *h.front_app.borrow_mut() = Some(APP);
        brain.say("ax.query", json!({"query_id": "q2"}));
        c.pump(T).unwrap();
        let res = brain.expect("ax.result");
        if !on {
            assert_eq!(res, json!({"query_id": "q2", "app": null, "elements": []}));
            assert!(h.ax_reads.borrow().is_empty(), "off: no app is read");
            continue;
        }
        assert_eq!(res["frame"], json!([1280, 800]));
        assert_eq!(res["app"], json!(null), "the app's name is not sent");
        let titles: Vec<&str> = res["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, ["Send", "Copy"], "{res}");
        assert_eq!(res["elements"][0]["n"], json!(1));
        assert_eq!(*h.ax_reads.borrow(), [APP]);
        // Element lines are not run in this mode: the brain writes clicks.
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "press #1", "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": 1}}]),
        );
        assert_eq!(r[0]["error"], json!("no_target_app"));
        assert!(h.acted.borrow().is_empty());
    }
}

/// Dry-run, background, guide and private sessions never read the front app.
#[test]
fn click_by_name_is_for_full_screen_drive_mode_only() {
    for (mode, private) in [(Mode::DryRun, false), (Mode::Background, true)] {
        let (mut c, mut brain, h) = session(mode, private);
        c.cfg.front_elements = true;
        *h.front_app.borrow_mut() = Some(TargetBinding { pid: 7, start_time: 7 });
        assert!(c.capture_once().unwrap());
        while !brain.idle() {}
        brain.say("ax.query", json!({"query_id": "q1"}));
        c.pump(T).unwrap();
        brain.expect("ax.result");
        assert!(
            h.ax_reads.borrow().iter().all(|b| *b == APP),
            "only the bound target, if any"
        );
    }
}
