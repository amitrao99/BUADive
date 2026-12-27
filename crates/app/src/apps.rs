//! `deskhand apps`: what is running, and what the config says about it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use deskhand_core::AllowedApp;

use crate::render::one_line;

/// What the kernel appends to `/proc/<pid>/exe` when the file was replaced.
const DELETED: &str = " (deleted)";

/// `running` holds one `(executable, pid)` pair per process on the bus.
pub fn report(
    running: &[(PathBuf, u32)],
    configured: &[AllowedApp],
    forbidden: &dyn Fn(&Path) -> Option<String>,
    config_path: &Path,
) -> String {
    if running.is_empty() {
        return "No applications are on the accessibility bus.\n\
                Run `deskhand setup`, then close and reopen the application.\n"
            .to_owned();
    }
    let mut by_exe: BTreeMap<&Path, BTreeSet<u32>> = BTreeMap::new();
    for (exe, pid) in running {
        by_exe.entry(exe).or_default().insert(*pid);
    }
    let mut taken: BTreeSet<String> = configured.iter().map(|a| a.name.clone()).collect();

    let mut out = String::from("Applications on the accessibility bus:\n");
    for (exe, pids) in by_exe {
        let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
        let shown = one_line(&exe.display().to_string());
        let _ = writeln!(out, "\n{shown}  (pid {})", pids.join(", "));
        if let Some(reason) = forbidden(exe) {
            let _ = writeln!(out, "  forbidden: {}", one_line(&reason));
        } else if let Some(app) = configured.iter().find(|a| a.exe == exe) {
            let _ = writeln!(out, "  allowed, as \"{}\"", one_line(&app.name));
        } else if let Some(path) = exe.to_str() {
            if path.ends_with(DELETED) {
                out.push_str("  its file was replaced since it started; restart it\n");
                continue;
            }
            let name = suggest_name(exe, &mut taken);
            let _ = writeln!(
                out,
                "  not allowed. To allow it, add to {}:\n\n\
                 [[app]]\nname = \"{name}\"\nexe = {}",
                one_line(&config_path.display().to_string()),
                one_line(&toml::Value::String(path.to_owned()).to_string()),
            );
        } else {
            out.push_str("  cannot be configured: its path is not valid UTF-8\n");
        }
    }
    out
}

/// A free name made of the characters the config accepts.
fn suggest_name(exe: &Path, taken: &mut BTreeSet<String>) -> String {
    let file = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let cleaned: String = file
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '_' | '-' => c,
            _ => '-',
        })
        .take(32)
        .collect();
    let base = match cleaned.trim_matches('-') {
        "" => "app",
        trimmed => trimmed,
    };
    let mut name = base.to_owned();
    let mut n = 1_u32;
    while !taken.insert(name.clone()) {
        n += 1;
        name = format!("{base}-{n}");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(name: &str, exe: &str) -> AllowedApp {
        AllowedApp {
            name: name.to_owned(),
            exe: PathBuf::from(exe),
            launch: vec![exe.to_owned()],
            auto_press: Vec::new(),
            auto_text: false,
        }
    }

    fn run(running: &[(&str, u32)], configured: &[AllowedApp]) -> String {
        let running: Vec<(PathBuf, u32)> = running
            .iter()
            .map(|(e, p)| (PathBuf::from(e), *p))
            .collect();
        let forbidden = |p: &Path| p.ends_with("konsole").then(|| "a terminal".to_owned());
        report(
            &running,
            configured,
            &forbidden,
            Path::new("/c/config.toml"),
        )
    }

    #[test]
    fn says_what_each_application_is() {
        let out = run(
            &[
                ("/usr/bin/kcalc", 11),
                ("/usr/bin/konsole", 12),
                ("/usr/bin/kwrite", 14),
                ("/usr/bin/kwrite", 13),
            ],
            &[allowed("calc", "/usr/bin/kcalc")],
        );
        assert!(
            out.contains("kcalc  (pid 11)\n  allowed, as \"calc\""),
            "{out}"
        );
        assert!(
            out.contains("konsole  (pid 12)\n  forbidden: a terminal"),
            "{out}"
        );
        assert!(out.contains("kwrite  (pid 13, 14)\n  not allowed"), "{out}");
        assert!(
            out.contains("name = \"kwrite\"\nexe = \"/usr/bin/kwrite\""),
            "{out}"
        );
        assert!(!out.contains("name = \"konsole\""), "{out}");
    }

    #[test]
    fn forbidden_wins_over_configured() {
        let out = run(
            &[("/usr/bin/konsole", 1)],
            &[allowed("t", "/usr/bin/konsole")],
        );
        assert!(out.contains("forbidden"), "{out}");
        assert!(!out.contains("allowed, as"), "{out}");
    }

    #[test]
    fn suggested_names_are_valid_and_free() {
        let out = run(
            &[("/a/My App.bin", 1), ("/b/kcalc", 2), ("/c/...", 3)],
            &[allowed("kcalc", "/usr/bin/kcalc")],
        );
        assert!(out.contains("name = \"my-app-bin\""), "{out}");
        assert!(out.contains("name = \"kcalc-2\""), "{out}");
    }

    #[test]
    fn hostile_paths_cannot_forge_output() {
        let out = run(&[("/tmp/x\n  allowed, as \"y\"\u{1b}[2J", 1)], &[]);
        assert!(!out.contains('\u{1b}'), "{out}");
        assert!(!out.contains("\n  allowed, as"), "{out}");
    }

    #[test]
    fn replaced_files_and_empty_lists() {
        assert!(run(&[("/usr/bin/kate (deleted)", 1)], &[]).contains("restart it"));
        assert!(run(&[], &[]).contains("deskhand setup"));
    }
}
