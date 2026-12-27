//! Approvals against a real pseudo-terminal: `/dev/tty`, flushing and Ctrl+C.

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use deskhand_core::{ApprovalRequest, User};
use signal_hook::consts::SIGINT;

use crate::terminal::{Terminal, Tty};
use crate::user::TerminalUser;

#[test]
fn approvals_on_a_real_terminal() {
    let output = Command::new("python3")
        .args(["-I", "-c", include_str!("../tests/pty_driver.py")])
        .arg(std::env::current_exe().unwrap())
        .output()
        .expect("python3 is needed for this test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn say(text: &str) {
    Tty::open().unwrap().write(text).unwrap();
}

/// The far side of the test above; does nothing unless it started us.
#[test]
#[ignore = "run by approvals_on_a_real_terminal inside a pseudo-terminal"]
fn child() {
    if std::env::var_os("DESKHAND_PTY_CHILD").is_none() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(SIGINT, Arc::clone(&stop)).unwrap();
    let request = ApprovalRequest {
        description: "Press button \"OK\"".to_owned(),
        reasons: vec!["testing".to_owned()],
        may_remember: false,
    };
    let approve = |name: &str| {
        let mut tty = Tty::open().unwrap();
        let mut progress = Vec::new();
        let answer = TerminalUser::new(Some(&mut tty), &mut progress, &stop).approve(&request);
        let stopped = stop.load(Ordering::SeqCst);
        say(&format!("RESULT {name} {answer:?} stop={stopped}\n"));
    };

    say("TYPE AHEAD NOW\n");
    std::thread::sleep(Duration::from_millis(700));
    approve("typeahead");
    approve("long");
    {
        let mut tty = Tty::open().unwrap();
        let mut progress = Vec::new();
        let answer = TerminalUser::new(Some(&mut tty), &mut progress, &stop).ask("Colour?");
        say(&format!("RESULT ask {answer:?}\n"));
    }
    approve("eof");
    approve("interrupt");
}
