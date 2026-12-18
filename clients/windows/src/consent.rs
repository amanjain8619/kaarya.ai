//! Drive mode's consent: the person at this computer types a word in the
//! console before the agent may use the real mouse and keyboard.
//!
//! There is no flag for it on purpose. A script, a scheduled task or a remote
//! helper can start the binary, but only someone at the keyboard can answer,
//! and a run whose input is not a console (piped, redirected, no window) is
//! refused instead of asked. The answer lasts for this run only.

use kaarya_client_core::runner::Args;

/// What the person types to allow drive mode (any letter case).
pub const DRIVE_WORD: &str = "DRIVE";

/// What drive mode does, shown before the question.
pub fn notice(a: &Args, talk_keys: &str) -> String {
    let scope = match &a.private {
        Some(name) => format!(
            "only inside {name}'s windows (Private mode): a click or key aimed anywhere else is refused, \
             but the pointer and keyboard are still yours, so keep {name} in front"
        ),
        None => "in ANY app on your screen, as if you did it yourself".into(),
    };
    let screen = match &a.private {
        Some(name) => format!("Only {name}'s windows are sent"),
        None => "Your whole primary screen is sent".into(),
    };
    let mut lines = vec![
        "==================== DRIVE MODE ====================".to_string(),
        " Kaarya will move YOUR mouse pointer and type with YOUR keyboard".to_string(),
        format!(" {scope}."),
        format!(" {screen} to the brain at {} and its model while this runs.", a.brain),
        " To take over at any moment: move the mouse, click or press a key.".to_string(),
        "   That stops the current step and lets go of any key it holds.".to_string(),
        " Esc twice stops everything.".to_string(),
        " Close windows you do not want seen or touched (mail, banking, passwords).".to_string(),
        " Do not use this on a work laptop.".to_string(),
    ];
    if a.live {
        lines.push(" LIVE: your microphone is ON THE WHOLE TIME, and it and your screen stream".to_string());
        lines.push("   to the live model's provider (Google for Gemini) until you stop.".to_string());
        lines.push(format!(
            "   Just talk. Hold {talk_keys} to cut its voice off; tap it to allow a step."
        ));
    }
    if a.voice {
        lines.push(format!(
            " Voice: hold {talk_keys} and speak; pressing it while the agent acts also takes over."
        ));
    }
    lines.push("====================================================".to_string());
    lines.join("\n")
}

/// Asks once. `is_console`: standard input is a console someone can type in;
/// `read_line`: one line from it. Ok only for the word itself.
pub fn ask(
    is_console: bool,
    read_line: impl FnOnce() -> std::io::Result<String>,
    output: &mut dyn FnMut(String),
) -> Result<(), String> {
    if !is_console {
        return Err(format!(
            "drive mode needs you at this computer: run it in a console window and type {DRIVE_WORD} when asked"
        ));
    }
    output(format!(
        "Type {DRIVE_WORD} and press Enter to allow drive mode for this run (anything else cancels):"
    ));
    let answer = read_line().map_err(|e| format!("could not read your answer: {e}"))?;
    if answer.trim().eq_ignore_ascii_case(DRIVE_WORD) {
        output("drive mode allowed for this run.".into());
        Ok(())
    } else {
        Err("drive mode not allowed: nothing was done".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaarya_client_core::protocol::Mode;
    use kaarya_client_core::runner::parse_args;

    fn answer(is_console: bool, typed: &str) -> (Result<(), String>, Vec<String>) {
        let mut out = Vec::new();
        let typed = typed.to_string();
        let r = ask(is_console, move || Ok(typed), &mut |l| out.push(l));
        (r, out)
    }

    #[test]
    fn only_the_word_typed_at_a_console_allows_drive() {
        for typed in ["DRIVE\r\n", "drive\n", "  Drive  "] {
            assert_eq!(answer(true, typed).0, Ok(()), "{typed:?}");
        }
        for typed in ["", "\r\n", "y", "yes", "DRIV", "DRIVE please", "no"] {
            let (r, _) = answer(true, typed);
            assert!(r.unwrap_err().contains("not allowed"), "{typed:?}");
        }
        let (r, out) = answer(true, "DRIVE");
        assert!(r.is_ok() && out[0].contains("Type DRIVE"), "{out:?}");
    }

    #[test]
    fn without_a_console_nothing_is_asked_and_drive_is_refused() {
        let mut out = Vec::new();
        let r = ask(false, || panic!("never read"), &mut |l| out.push(l));
        assert!(r.unwrap_err().contains("console"));
        assert!(out.is_empty());
        let mut out = Vec::new();
        let r = ask(true, || Err(std::io::Error::other("closed")), &mut |l| out.push(l));
        assert!(r.unwrap_err().contains("could not read"));
    }

    #[test]
    fn the_notice_says_what_is_touched_what_is_sent_and_how_to_stop() {
        let full = parse_args(&["--mode".into(), "drive".into(), "--voice".into()]).unwrap();
        assert_eq!(full.mode, Mode::Drive);
        let n = notice(&full, "Ctrl+Space");
        for needle in [
            "ANY app",
            "whole primary screen",
            "Esc twice",
            "take over",
            "Ctrl+Space",
            "work laptop",
        ] {
            assert!(n.contains(needle), "{needle}: {n}");
        }
        let private = parse_args(&["--mode".into(), "drive".into(), "--private".into(), "notepad".into()]).unwrap();
        let n = notice(&private, "Ctrl+Space");
        assert!(
            n.contains("only inside notepad") && n.contains("Only notepad's windows"),
            "{n}"
        );
        assert!(!n.contains("Voice"));
    }
}
