//! The interactive prompt: one goal at a time, read from the terminal.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::cli::MAX_GOAL_CHARS;
use crate::exit;
use crate::terminal::{Input, Terminal};

/// Runs until `quit`, end of file, or Ctrl+C at the prompt. `run_goal` handles
/// its own errors; a task that fails or is stopped returns to the prompt.
pub fn interactive(
    terminal: &mut dyn Terminal,
    stop: &AtomicBool,
    run_goal: &mut dyn FnMut(&str, &mut dyn Terminal),
) -> u8 {
    loop {
        // A Ctrl+C that stopped the last task has been dealt with.
        stop.store(false, Ordering::SeqCst);
        // Like approvals, a goal typed before the prompt was there is dropped.
        if terminal.discard_input().is_err() || terminal.write("\ndeskhand> ").is_err() {
            return exit::FAILED;
        }
        match terminal.read_line(stop) {
            Ok(Input::Line(line)) => match line.trim() {
                "" => {}
                "quit" => return exit::DONE,
                goal if goal.chars().count() <= MAX_GOAL_CHARS => run_goal(goal, terminal),
                _ => too_long(terminal),
            },
            Ok(Input::TooLong) => too_long(terminal),
            Ok(Input::Eof) => {
                let _ = terminal.write("\n");
                return exit::DONE;
            }
            Ok(Input::Interrupted) => {
                let _ = terminal.write("\n");
                return exit::STOPPED;
            }
            Err(_) => return exit::FAILED,
        }
    }
}

fn too_long(terminal: &mut dyn Terminal) {
    let _ = terminal.write("That goal is too long; it was ignored.\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::FakeTerminal;

    fn drive(mut terminal: FakeTerminal) -> (u8, Vec<String>) {
        let stop = AtomicBool::new(false);
        let mut goals = Vec::new();
        let code = interactive(&mut terminal, &stop, &mut |goal, _| {
            goals.push(goal.to_owned());
        });
        (code, goals)
    }

    #[test]
    fn runs_each_goal_and_ignores_empty_lines() {
        let (code, goals) = drive(FakeTerminal::typing(&[
            "", "  ", " one ", "two", "quit", "x",
        ]));
        assert_eq!(code, exit::DONE);
        assert_eq!(goals, ["one", "two"]);
    }

    #[test]
    fn end_of_file_exits_cleanly() {
        assert_eq!(drive(FakeTerminal::typing(&["one"])).0, exit::DONE);
    }

    #[test]
    fn ctrl_c_while_idle_exits() {
        let mut terminal = FakeTerminal::default();
        terminal.inputs.push_back(Ok(Input::Interrupted));
        terminal
            .inputs
            .push_back(Ok(Input::Line("never".to_owned())));
        assert_eq!(drive(terminal), (exit::STOPPED, Vec::new()));
    }

    #[test]
    fn a_stopped_task_returns_to_the_prompt() {
        let stop = AtomicBool::new(false);
        let mut terminal = FakeTerminal::typing(&["first", "second"]);
        let mut seen = Vec::new();
        interactive(&mut terminal, &stop, &mut |_, _| {
            // The flag is clear at the start of each task, then Ctrl+C arrives.
            seen.push(stop.load(Ordering::SeqCst));
            stop.store(true, Ordering::SeqCst);
        });
        assert_eq!(seen, [false, false]);
    }

    #[test]
    fn overlong_goals_are_not_run() {
        let long = "a".repeat(MAX_GOAL_CHARS + 1);
        let mut terminal = FakeTerminal::typing(&[&long]);
        terminal.inputs.push_back(Ok(Input::TooLong));
        assert_eq!(drive(terminal).1, Vec::<String>::new());
    }
}
