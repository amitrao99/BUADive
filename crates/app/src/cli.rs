//! The command line. Small and hand-written: anything unrecognised is an error.

use std::ffi::OsString;

pub const DEFAULT_LOG_ENTRIES: usize = 20;
const MAX_LOG_ENTRIES: usize = 100_000;
/// Longest goal accepted on the command line, in characters.
pub const MAX_GOAL_CHARS: usize = 4_000;

pub const HELP: &str = "\
Deskhand: lets a language model operate the applications you allow, asking first.

Usage:
  deskhand                  interactive prompt, one goal at a time
  deskhand run \"<goal>\"     carry out one task
  deskhand setup            turn accessibility on and write a starter config
  deskhand apps             list running applications and whether they are allowed
  deskhand doctor           check the session, config and claude CLI (no model call)
  deskhand log [n]          show the last n audit entries (default 20)

Options:
  -h, --help                show this help
  -V, --version             show the version
  --                        treat what follows as text, even if it starts with -

Exit codes: 0 done, 1 failed or step limit, 2 usage or config error, 130 stopped.
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Interactive,
    Run { goal: String },
    Setup,
    Apps,
    Doctor,
    Log { count: usize },
    Help,
    Version,
}

/// Parses the arguments that follow the program name.
pub fn parse<I>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut words = Vec::new();
    let mut options_allowed = true;
    let mut help = false;
    let mut version = false;
    for raw in args {
        let Ok(arg) = raw.into_string() else {
            return Err("arguments must be valid UTF-8".to_owned());
        };
        if options_allowed && arg.len() > 1 && arg.starts_with('-') {
            match arg.as_str() {
                "--" => options_allowed = false,
                "-h" | "--help" => help = true,
                "-V" | "--version" => version = true,
                _ => return Err(format!("unknown option {}", quoted(&arg))),
            }
        } else {
            words.push(arg);
        }
    }
    if help {
        return Ok(Command::Help);
    }
    if version {
        return Ok(Command::Version);
    }

    let mut words = words.into_iter();
    let Some(name) = words.next() else {
        return Ok(Command::Interactive);
    };
    let first = words.next();
    if words.next().is_some() {
        return Err(match name.as_str() {
            "run" => "run takes one goal; put quotes around it".to_owned(),
            _ => format!("too many arguments for {}", quoted(&name)),
        });
    }
    match (name.as_str(), first) {
        ("run", Some(goal)) => check_goal(goal).map(|goal| Command::Run { goal }),
        ("run", None) => Err("run needs a goal, for example: deskhand run \"...\"".to_owned()),
        ("setup", None) => Ok(Command::Setup),
        ("apps", None) => Ok(Command::Apps),
        ("doctor", None) => Ok(Command::Doctor),
        ("log", None) => Ok(Command::Log {
            count: DEFAULT_LOG_ENTRIES,
        }),
        ("log", Some(n)) => match n.parse::<usize>() {
            Ok(count) if (1..=MAX_LOG_ENTRIES).contains(&count) => Ok(Command::Log { count }),
            _ => Err(format!(
                "log takes a number from 1 to {MAX_LOG_ENTRIES}, not {}",
                quoted(&n)
            )),
        },
        ("setup" | "apps" | "doctor", Some(_)) => Err(format!("{name} takes no arguments")),
        _ => Err(format!("unknown command {}", quoted(&name))),
    }
}

fn check_goal(goal: String) -> Result<String, String> {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return Err("the goal is empty".to_owned());
    }
    if trimmed.chars().count() > MAX_GOAL_CHARS {
        return Err(format!(
            "the goal is longer than {MAX_GOAL_CHARS} characters"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Echoes an argument back without letting it control the terminal.
fn quoted(arg: &str) -> String {
    let mut short: String = arg.chars().take(60).collect();
    if short.len() < arg.len() {
        short.push_str("...");
    }
    format!("\"{}\"", short.escape_debug())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn commands() {
        assert_eq!(run(&[]), Ok(Command::Interactive));
        assert_eq!(run(&["setup"]), Ok(Command::Setup));
        assert_eq!(run(&["apps"]), Ok(Command::Apps));
        assert_eq!(run(&["doctor"]), Ok(Command::Doctor));
        assert_eq!(run(&["log"]), Ok(Command::Log { count: 20 }));
        assert_eq!(run(&["log", "3"]), Ok(Command::Log { count: 3 }));
        assert_eq!(
            run(&["run", " add 2 and 2 "]),
            Ok(Command::Run {
                goal: "add 2 and 2".to_owned()
            })
        );
    }

    #[test]
    fn help_and_version() {
        for args in [&["--help"][..], &["-h"], &["run", "--help"]] {
            assert_eq!(run(args), Ok(Command::Help));
        }
        for args in [&["--version"][..], &["-V"]] {
            assert_eq!(run(args), Ok(Command::Version));
        }
    }

    #[test]
    fn unknown_options_and_commands_are_errors() {
        for args in [
            &["--yes"][..],
            &["-y"],
            &["run", "--auto-approve", "goal"],
            &["--help", "--bogus"],
            &["frobnicate"],
            &["setup", "now"],
            &["apps", "x"],
            &["log", "0"],
            &["log", "-1"],
            &["log", "all"],
            &["log", "1", "2"],
            &["run"],
            &["run", "two", "words"],
            &["run", "   "],
        ] {
            assert!(run(args).is_err(), "{args:?} should be refused");
        }
    }

    #[test]
    fn double_dash_allows_a_goal_starting_with_a_dash() {
        assert_eq!(
            run(&["run", "--", "-5 plus 3"]),
            Ok(Command::Run {
                goal: "-5 plus 3".to_owned()
            })
        );
    }

    #[test]
    fn overlong_goal_is_refused() {
        let long = "a".repeat(MAX_GOAL_CHARS + 1);
        assert!(run(&["run", &long]).is_err());
    }

    #[test]
    fn errors_do_not_echo_escape_sequences() {
        let error = run(&["--\u{1b}[2J"]).unwrap_err();
        assert!(!error.contains('\u{1b}'));
    }

    #[test]
    fn non_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        assert!(parse([OsString::from_vec(vec![0xff])]).is_err());
    }
}
