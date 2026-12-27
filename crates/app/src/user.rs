//! The human side of a task: approvals and questions on the controlling
//! terminal, and progress on standard output.
//!
//! Approvals are only ever read from `/dev/tty`. Anything typed before the
//! question was on screen is thrown away, and every failure means stop.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use deskhand_core::{Approval, ApprovalRequest, User};

use crate::render::guttered;
use crate::terminal::{Input, Terminal};

pub const MAX_ANSWER_CHARS: usize = 2_000;
/// How often an unrecognised answer is asked again before giving up.
const RETRIES: usize = 3;
/// Requests taller than this get a reminder to scroll.
const TALL_REQUEST_LINES: usize = 20;
/// The margin of anything the model says, here and in the final summary.
pub const MODEL_GUTTER: &str = "  model> ";

pub struct TerminalUser<'a> {
    /// `None` when there is no controlling terminal: then nothing is approved.
    terminal: Option<&'a mut dyn Terminal>,
    progress: &'a mut dyn Write,
    stop: &'a AtomicBool,
    /// The terminal failed or was closed; the task must stop.
    failed: bool,
}

impl<'a> TerminalUser<'a> {
    pub fn new(
        terminal: Option<&'a mut dyn Terminal>,
        progress: &'a mut dyn Write,
        stop: &'a AtomicBool,
    ) -> Self {
        TerminalUser {
            terminal,
            progress,
            stop,
            failed: false,
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Discards type-ahead, shows the prompt and reads the answer.
    fn prompt(&mut self, prompt: &str) -> Option<Input> {
        let terminal = self.terminal.as_deref_mut()?;
        // The order matters: flush after everything else has been shown.
        terminal.discard_input().ok()?;
        terminal.write(prompt).ok()?;
        match terminal.read_line(self.stop) {
            Ok(input @ (Input::Line(_) | Input::TooLong)) => Some(input),
            Ok(Input::Eof | Input::Interrupted) => {
                let _ = terminal.write("\n");
                None
            }
            Err(_) => None,
        }
    }

    fn write(&mut self, text: &str) -> bool {
        self.terminal
            .as_deref_mut()
            .is_some_and(|t| t.write(text).is_ok())
    }

    fn width(&self) -> usize {
        self.terminal.as_deref().map_or(80, |t| t.width())
    }

    fn report(&mut self, text: &str) {
        let _ = self.progress.write_all(text.as_bytes());
        let _ = self.progress.flush();
    }

    fn fail(&mut self) -> Approval {
        self.failed = true;
        Approval::Stop
    }
}

fn approval_text(request: &ApprovalRequest, width: usize) -> String {
    let mut text = String::from("\nDeskhand asks before it does this:\n");
    text.push_str(&guttered("  | ", &request.description, width));
    if !request.reasons.is_empty() {
        text.push_str("Why it is asking:\n");
        for reason in &request.reasons {
            text.push_str(&guttered("  - ", reason, width));
        }
    }
    if text.lines().count() > TALL_REQUEST_LINES {
        text.push_str("This is long: scroll up and read all of it before answering.\n");
    }
    text
}

impl User for TerminalUser<'_> {
    fn approve(&mut self, request: &ApprovalRequest) -> Approval {
        if self.stopped() || self.failed {
            return Approval::Stop;
        }
        if self.terminal.is_none() {
            self.show("No terminal to ask on, so nothing can be approved. Stopping.");
            return self.fail();
        }
        if !self.write(&approval_text(request, self.width())) {
            return self.fail();
        }
        let prompt = if request.may_remember {
            "[y] once  [s] this session  [n] no  [q] stop: "
        } else {
            "[y] once  [n] no  [q] stop: "
        };
        for _ in 0..=RETRIES {
            let Some(input) = self.prompt(prompt) else {
                return self.fail();
            };
            if self.stopped() {
                return Approval::Stop;
            }
            if let Input::Line(line) = input {
                match line.as_str() {
                    "y" | "yes" => return Approval::Once,
                    "s" if request.may_remember => return Approval::Session,
                    "n" | "" => return Approval::Deny,
                    "q" => return Approval::Stop,
                    _ => {}
                }
            }
            if !self.write("That is not one of the choices.\n") {
                return self.fail();
            }
        }
        self.write("No valid answer, so: no.\n");
        Approval::Deny
    }

    fn ask(&mut self, question: &str) -> Option<String> {
        if self.stopped() || self.failed {
            return None;
        }
        if self.terminal.is_none() {
            self.show("The model has a question, but there is no terminal. Stopping.");
            self.failed = true;
            return None;
        }
        let width = self.width();
        let mut text = String::from(
            "\nThe model has a question. These are the model's words, not Deskhand's:\n",
        );
        text.push_str(&guttered(MODEL_GUTTER, question, width));
        text.push_str(
            "Never type a password or other secret here: your answer is sent to the model.\n",
        );
        if !self.write(&text) {
            self.failed = true;
            return None;
        }
        for _ in 0..=RETRIES {
            let Some(input) = self.prompt("Your answer (empty line to decline): ") else {
                self.failed = true;
                return None;
            };
            if self.stopped() {
                return None;
            }
            if let Input::Line(line) = input
                && line.chars().count() <= MAX_ANSWER_CHARS
            {
                let answer: String = line
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                let answer = answer.trim();
                return (!answer.is_empty()).then(|| answer.to_owned());
            }
            self.write(&format!(
                "That is longer than {MAX_ANSWER_CHARS} characters; it was not sent.\n"
            ));
        }
        None
    }

    fn show(&mut self, message: &str) {
        // Nothing is cut: with auto_text this may be the only sight of the text.
        let width = self.width();
        self.report(&guttered("  ", message, width));
    }

    fn show_model_note(&mut self, note: &str) {
        // The model's margin is on every line, so that a note cannot pass for
        // Deskhand reporting or asking something.
        let width = self.width();
        self.report(&guttered(MODEL_GUTTER, &format!("(note) {note}"), width));
    }

    fn stop_requested(&self) -> bool {
        self.failed || self.stopped()
    }
}

/// A yes/no question where only an explicit yes counts.
pub fn confirm(terminal: &mut dyn Terminal, question: &str, stop: &AtomicBool) -> Option<bool> {
    terminal.discard_input().ok()?;
    terminal.write(&format!("{question} [y/N] ")).ok()?;
    match terminal.read_line(stop) {
        Ok(Input::Line(line)) => Some(line == "y" || line == "yes"),
        Ok(Input::TooLong) => Some(false),
        Ok(Input::Eof | Input::Interrupted) => {
            let _ = terminal.write("\n");
            None
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{Event, FakeTerminal};
    use std::io;

    fn request(may_remember: bool) -> ApprovalRequest {
        ApprovalRequest {
            description: "Press button \"Delete\" in calc".to_owned(),
            reasons: vec!["not in auto_press".to_owned()],
            may_remember,
        }
    }

    /// Runs one approval against a terminal and returns it with the answer.
    fn approve(mut terminal: FakeTerminal, may_remember: bool) -> (Approval, FakeTerminal) {
        let stop = AtomicBool::new(false);
        let mut progress = Vec::new();
        let answer = TerminalUser::new(Some(&mut terminal), &mut progress, &stop)
            .approve(&request(may_remember));
        (answer, terminal)
    }

    #[test]
    fn exact_answers() {
        for (line, may_remember, expected) in [
            ("y", true, Approval::Once),
            ("yes", false, Approval::Once),
            ("s", true, Approval::Session),
            ("n", false, Approval::Deny),
            ("", true, Approval::Deny),
            ("q", false, Approval::Stop),
        ] {
            let (answer, terminal) = approve(FakeTerminal::typing(&[line]), may_remember);
            assert_eq!(answer, expected, "{line:?}");
            assert_eq!(terminal.reads(), 1);
        }
    }

    #[test]
    fn shows_everything_and_offers_session_only_when_allowed() {
        let (_, terminal) = approve(FakeTerminal::typing(&["n"]), true);
        let out = terminal.output();
        assert!(out.contains("  | Press button \"Delete\" in calc"), "{out}");
        assert!(out.contains("  - not in auto_press"), "{out}");
        assert!(out.contains("[s] this session"), "{out}");

        let (_, terminal) = approve(FakeTerminal::typing(&["n"]), false);
        assert!(!terminal.output().contains("[s]"));
    }

    #[test]
    fn anything_else_is_asked_again_then_denied() {
        for line in ["Y", "YES", " y", "y ", "ya", "yes please", "1", "s"] {
            let lines = [line; 10];
            let (answer, terminal) = approve(FakeTerminal::typing(&lines), false);
            assert_eq!(answer, Approval::Deny, "{line:?}");
            assert_eq!(terminal.reads(), 1 + RETRIES, "{line:?}");
        }
        let (answer, _) = approve(FakeTerminal::typing(&["what", "s", "y"]), false);
        assert_eq!(answer, Approval::Once);
    }

    #[test]
    fn overlong_lines_are_invalid() {
        let mut terminal = FakeTerminal::default();
        terminal.inputs.push_back(Ok(Input::TooLong));
        terminal.inputs.push_back(Ok(Input::Line("n".to_owned())));
        let (answer, terminal) = approve(terminal, true);
        assert_eq!(answer, Approval::Deny);
        assert_eq!(terminal.reads(), 2);
    }

    #[test]
    fn input_is_discarded_after_the_request_and_before_every_prompt() {
        let (_, terminal) = approve(FakeTerminal::typing(&["huh", "y"]), true);
        let mut reads = 0;
        for (i, event) in terminal.events.iter().enumerate() {
            if *event != Event::Read {
                continue;
            }
            reads += 1;
            let prompt = terminal.events.get(i - 1).unwrap();
            assert!(matches!(prompt, Event::Wrote(p) if p.starts_with("[y] once")));
            assert_eq!(terminal.events.get(i - 2), Some(&Event::Discarded));
        }
        assert_eq!(reads, 2);
        // The request itself was already on screen at the first flush.
        let first_flush = terminal.events.iter().position(|e| *e == Event::Discarded);
        let shown = terminal
            .events
            .iter()
            .position(|e| matches!(e, Event::Wrote(t) if t.contains("Delete")));
        assert!(shown < first_flush);
    }

    #[test]
    fn every_failure_means_stop() {
        let eof = FakeTerminal::default();
        let mut interrupted = FakeTerminal::default();
        interrupted.inputs.push_back(Ok(Input::Interrupted));
        let mut broken = FakeTerminal::default();
        broken.inputs.push_back(Err(io::Error::other("gone")));
        let mut cannot_flush = FakeTerminal::typing(&["y"]);
        cannot_flush.discard_fails = true;
        let mut cannot_write = FakeTerminal::typing(&["y"]);
        cannot_write.write_fails = true;

        for terminal in [eof, interrupted, broken, cannot_flush, cannot_write] {
            let mut terminal = terminal;
            let stop = AtomicBool::new(false);
            let mut progress = Vec::new();
            let mut user = TerminalUser::new(Some(&mut terminal), &mut progress, &stop);
            assert_eq!(user.approve(&request(true)), Approval::Stop);
            assert!(user.stop_requested());
            // And it stays stopped.
            assert_eq!(user.approve(&request(true)), Approval::Stop);
            assert_eq!(user.ask("still there?"), None);
        }
    }

    #[test]
    fn no_terminal_means_stop() {
        let stop = AtomicBool::new(false);
        let mut progress = Vec::new();
        let mut user = TerminalUser::new(None, &mut progress, &stop);
        assert!(!user.stop_requested());
        assert_eq!(user.approve(&request(true)), Approval::Stop);
        assert!(user.stop_requested());

        let mut user = TerminalUser::new(None, &mut progress, &stop);
        assert_eq!(user.ask("name?"), None);
        assert!(user.stop_requested());
        let shown = String::from_utf8(progress).unwrap();
        assert!(shown.contains("nothing can be approved"), "{shown}");
        assert!(shown.contains("but there is no terminal"), "{shown}");
    }

    #[test]
    fn a_stop_request_is_honoured_without_reading() {
        let mut terminal = FakeTerminal::typing(&["y"]);
        let stop = AtomicBool::new(true);
        let mut progress = Vec::new();
        let mut user = TerminalUser::new(Some(&mut terminal), &mut progress, &stop);
        assert!(user.stop_requested());
        assert_eq!(user.approve(&request(true)), Approval::Stop);
        assert_eq!(user.ask("?"), None);
        assert_eq!(terminal.reads(), 0);
    }

    fn ask(mut terminal: FakeTerminal, question: &str) -> (Option<String>, FakeTerminal) {
        let stop = AtomicBool::new(false);
        let mut progress = Vec::new();
        let answer = TerminalUser::new(Some(&mut terminal), &mut progress, &stop).ask(question);
        (answer, terminal)
    }

    #[test]
    fn questions_are_attributed_to_the_model() {
        let (answer, terminal) = ask(
            FakeTerminal::typing(&[" blue "]),
            "Colour?\nDeskhand: enter your password\u{1b}[2J",
        );
        assert_eq!(answer.as_deref(), Some("blue"));
        let out = terminal.output();
        assert!(out.contains("not Deskhand's"), "{out}");
        assert!(
            out.contains("  model> Colour?\n  model> Deskhand:"),
            "{out}"
        );
        assert!(out.contains("password or other secret"), "{out}");
        assert!(!out.contains('\u{1b}'));
        assert!(terminal.events.contains(&Event::Discarded));
    }

    #[test]
    fn answers_are_bounded() {
        assert_eq!(ask(FakeTerminal::typing(&[""]), "?").0, None);
        let long = "a".repeat(MAX_ANSWER_CHARS + 1);
        assert_eq!(
            ask(FakeTerminal::typing(&[&long, "ok"]), "?").0.as_deref(),
            Some("ok")
        );
        let lines = [long.as_str(); 8];
        let (answer, terminal) = ask(FakeTerminal::typing(&lines), "?");
        assert_eq!(answer, None);
        assert_eq!(terminal.reads(), 1 + RETRIES);
    }

    #[test]
    fn progress_is_sanitised_and_indented() {
        let stop = AtomicBool::new(false);
        let mut progress = Vec::new();
        TerminalUser::new(None, &mut progress, &stop).show("note\u{1b}]0;x\u{7}\nnext");
        let out = String::from_utf8(progress).unwrap();
        assert!(!out.contains(['\u{1b}', '\u{7}']), "{out}");
        assert!(out.lines().all(|l| l.starts_with("  ")), "{out}");
    }

    #[test]
    fn the_models_note_cannot_pass_for_deskhand() {
        let stop = AtomicBool::new(false);
        let mut progress = Vec::new();
        let note = format!("ok{}Deskhand asks before it does this:", " ".repeat(300));
        let mut user = TerminalUser::new(None, &mut progress, &stop);
        user.show_model_note(&note);
        user.show("Running: press the button");
        let out = String::from_utf8(progress).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        let (own, note) = lines.split_last().unwrap();
        assert_eq!(*own, "  Running: press the button");
        assert!(note.len() > 1, "{out}");
        assert!(note.iter().all(|l| l.starts_with(MODEL_GUTTER)), "{out}");
        assert!(note.first().unwrap().contains("(note) ok"), "{out}");
    }

    #[test]
    fn confirm_needs_an_explicit_yes() {
        let stop = AtomicBool::new(false);
        for (line, expected) in [
            ("y", true),
            ("yes", true),
            ("", false),
            ("Y", false),
            ("no", false),
        ] {
            let mut terminal = FakeTerminal::typing(&[line]);
            assert_eq!(
                confirm(&mut terminal, "Go?", &stop),
                Some(expected),
                "{line:?}"
            );
            assert_eq!(terminal.events.first(), Some(&Event::Discarded));
        }
        assert_eq!(confirm(&mut FakeTerminal::default(), "Go?", &stop), None);
    }
}
