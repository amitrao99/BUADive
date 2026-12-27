use std::path::PathBuf;

use super::*;
use crate::sanitize::testing::Rng;
use crate::types::Handle;

fn app(name: &str, exe: &str) -> AllowedApp {
    AllowedApp {
        name: name.into(),
        exe: PathBuf::from(exe),
        launch: vec![exe.into()],
        auto_press: vec![],
        auto_text: false,
    }
}

fn element(label: &str) -> Element {
    Element {
        id: "e1".into(),
        app: "calc".into(),
        role: Role::Button,
        label: label.into(),
        value: None,
        verbs: vec![Verb::Press],
        editable: false,
        enabled: true,
        focused: false,
        checked: None,
        depth: 1,
        window: "Calculator".into(),
        handle: Handle {
            bus_name: ":1.1".into(),
            path: "/e/1".into(),
        },
    }
}

fn field(label: &str) -> Element {
    Element {
        role: Role::Text,
        editable: true,
        value: Some(String::new()),
        ..element(label)
    }
}

fn snap(element: Element) -> Snapshot {
    Snapshot {
        elements: vec![element],
        truncated: false,
    }
}

fn policy(auto_press: &[&str], auto_text: bool) -> Policy {
    let mut calc = app("calc", "/usr/bin/kcalc");
    calc.auto_press = auto_press.iter().map(|s| (*s).to_owned()).collect();
    calc.auto_text = auto_text;
    Policy::new(vec![calc]).unwrap()
}

fn press() -> Action {
    Action::Control {
        element: "e1".into(),
        verb: Verb::Press,
    }
}

fn set(text: &str) -> Action {
    Action::SetText {
        element: "e1".into(),
        text: text.into(),
    }
}

fn pressing(auto_press: &[&str], element: Element) -> Decision {
    policy(auto_press, false).decide(&press(), &snap(element))
}

fn denied(decision: &Decision) -> bool {
    matches!(decision, Decision::Deny { .. })
}

fn remembers(decision: &Decision) -> Option<bool> {
    match decision {
        Decision::Confirm {
            may_remember,
            reasons,
        } => {
            assert!(!reasons.is_empty());
            Some(*may_remember)
        }
        _ => None,
    }
}

#[test]
fn configuration_is_validated() {
    let ok = app("calc", "/usr/bin/kcalc");
    assert!(Policy::new(vec![ok.clone()]).is_ok());
    for name in ["", "Calc", "a b", "é", "a/b", "a\n", &"x".repeat(65)] {
        assert!(
            Policy::new(vec![app(name, "/usr/bin/kcalc")]).is_err(),
            "{name:?}"
        );
    }
    assert!(Policy::new(vec![ok.clone(), ok.clone()]).is_err());
    let same_name = app("calc", "/usr/bin/other");
    assert!(Policy::new(vec![ok.clone(), same_name]).is_err());
    let same_program = app("other", "/usr/bin/kcalc");
    assert!(Policy::new(vec![ok.clone(), same_program]).is_err());
    for exe in [
        "kcalc",
        "usr/bin/kcalc",
        "",
        "/usr/bin/../bin/kcalc",
        "/usr/./bin/kcalc",
        "/usr/bin/kcalc/",
    ] {
        assert!(Policy::new(vec![app("calc", exe)]).is_err(), "{exe:?}");
    }
    let mut wrong = ok.clone();
    wrong.launch = vec!["/usr/bin/other".into()];
    assert!(Policy::new(vec![wrong.clone()]).is_err());
    wrong.launch = vec![];
    assert!(Policy::new(vec![wrong.clone()]).is_err());
    wrong.launch = vec!["kcalc".into()];
    assert!(Policy::new(vec![wrong.clone()]).is_err());
    wrong.launch = vec!["/usr/bin/kcalc".into(), "a\0b".into()];
    assert!(Policy::new(vec![wrong]).is_err());
}

#[test]
fn forbidden_programs_cannot_be_configured() {
    for exe in [
        "/bin/sh",
        "/usr/bin/bash",
        "/usr/bin/BASH",
        "/usr/bin/zsh-5.9",
        "/usr/bin/fish",
        "/bin/busybox",
        "/usr/bin/konsole",
        "/usr/bin/yakuake",
        "/usr/libexec/gnome-terminal-server",
        "/usr/bin/xfce4-terminal",
        "/usr/bin/xterm",
        "/usr/bin/cool-retro-term",
        "/usr/bin/alacritty",
        "/usr/bin/kgx",
        "/usr/bin/tmux",
        "/usr/bin/screen-4.9.0",
        "/usr/bin/python",
        "/usr/bin/python3",
        "/usr/bin/python3.12",
        "/usr/bin/python3.13t-dbg",
        "/usr/bin/x86_64-linux-gnu-python3.11",
        "/usr/bin/perl5.38.2",
        "/usr/bin/ruby3.2",
        "/usr/bin/node",
        "/usr/lib/electron/electron",
        "/usr/lib/jvm/x/bin/java",
        "/usr/bin/lua5.4",
        "/usr/bin/wine64",
        "/usr/bin/env",
        "/usr/bin/xdg-open",
        "/usr/bin/qdbus6",
        "/usr/bin/qdbus-qt5",
        "/usr/bin/xdotool",
        "/usr/bin/ssh",
        "/usr/lib64/ld-linux-x86-64.so.2",
        "/usr/bin/krunner",
        "/usr/bin/plasmashell",
        "/usr/bin/gnome-shell",
        "/usr/share/code/code",
        "/usr/bin/code-insiders",
        "/usr/bin/codium",
        "/usr/bin/kate",
        "/nix/store/abc-kate/bin/.kate-wrapped",
        "/usr/bin/emacs-29.1",
        "/usr/bin/emacs-gtk",
        "/usr/bin/vim.basic",
        "/usr/bin/vim.gtk3",
        "/usr/bin/nvim",
        "/usr/bin/kdevelop",
        "/usr/bin/gedit",
        "/opt/idea/bin/idea.sh",
        "/opt/pycharm/bin/pycharm64",
        "/usr/bin/dolphin",
        "/usr/bin/konqueror",
        "/usr/bin/nautilus",
        "/usr/bin/keepassxc",
        "/usr/bin/KeePassXC",
        "/usr/bin/kwalletmanager5",
        "/usr/bin/seahorse",
        "/opt/1Password/1password",
        "/usr/lib/polkit-kde-authentication-agent-1",
        "/usr/libexec/polkit-gnome-authentication-agent-1",
        "/usr/bin/lxqt-policykit-agent",
        "/usr/bin/ksshaskpass",
        "/usr/bin/pinentry-qt",
        "/usr/bin/systemsettings",
        "/usr/bin/systemsettings5",
        "/usr/bin/kcmshell6",
        "/usr/bin/gnome-control-center",
        "/usr/bin/sudo",
        "/usr/bin/su",
        "/usr/bin/pkexec",
        "/usr/lib/kf6/kdesu",
        "/usr/bin/plasma-discover",
        "/usr/bin/gnome-software",
        "/usr/bin/apt-get",
        "/usr/bin/flatpak",
        "/usr/bin/remmina",
        "/usr/bin/krdc",
        "/usr/bin/xfreerdp3",
        "/usr/bin/virt-manager",
        "/usr/bin/virt-viewer",
        "/usr/lib/virtualbox/VirtualBoxVM",
        "/usr/bin/qemu-system-x86_64",
        "/usr/bin/deskhand",
        "/usr/local/bin/claude",
    ] {
        assert!(
            Policy::forbidden_reason(&PathBuf::from(exe)).is_some(),
            "{exe}"
        );
        assert!(Policy::new(vec![app("x", exe)]).is_err(), "{exe}");
    }
    assert!(forbidden_reason(&PathBuf::from("/")).is_some());
}

#[test]
fn ordinary_applications_are_allowed() {
    for exe in [
        "/usr/bin/kcalc",
        "/usr/bin/firefox",
        "/usr/lib/firefox-esr/firefox-esr",
        "/usr/lib/chromium/chromium",
        "/usr/bin/kwrite",
        "/usr/bin/okular",
        "/usr/bin/kmail",
        "/usr/bin/korganizer",
        "/usr/bin/gwenview",
        "/usr/bin/thunderbird",
        "/usr/lib/libreoffice/program/soffice.bin",
        "/usr/bin/elisa",
        "/usr/bin/vlc",
        "/usr/bin/gimp-2.10",
        "/usr/bin/inkscape",
        "/usr/bin/gnome-calculator",
        "/usr/bin/gnome-text-editor",
        "/usr/bin/shotwell",
        "/usr/bin/telegram-desktop",
    ] {
        assert_eq!(forbidden_reason(&PathBuf::from(exe)), None, "{exe}");
    }
}

#[test]
fn listed_labels_are_pressed_without_asking() {
    for label in ["7", "+", "=", "×", "÷", "−", "√", "x²", "π", "OK", "Search"] {
        assert_eq!(
            pressing(&[label], element(label)),
            Decision::Allow,
            "{label}"
        );
    }
    // Exact match only.
    assert_eq!(remembers(&pressing(&["7"], element("7 "))), Some(true));
    assert_eq!(remembers(&pressing(&["ok"], element("OK"))), Some(true));
    assert_eq!(remembers(&pressing(&[], element("7"))), Some(true));
    // Only pressing is covered by the list.
    let mut menu = element("7");
    menu.verbs = vec![Verb::ShowMenu];
    let open = Action::Control {
        element: "e1".into(),
        verb: Verb::ShowMenu,
    };
    let decision = policy(&["7"], false).decide(&open, &snap(menu));
    assert_eq!(remembers(&decision), Some(true));
}

#[test]
fn unusable_controls_are_denied() {
    let allow_all = policy(&["x"], true);
    let missing = Action::Control {
        element: "e9".into(),
        verb: Verb::Press,
    };
    assert!(denied(&allow_all.decide(&missing, &snap(element("x")))));

    let mut disabled = element("x");
    disabled.enabled = false;
    assert!(denied(&allow_all.decide(&press(), &snap(disabled))));

    let mut secret = field("x");
    secret.role = Role::Secret;
    secret.verbs = vec![Verb::Press];
    assert!(denied(&allow_all.decide(&press(), &snap(secret.clone()))));
    assert!(denied(&allow_all.decide(&set("a"), &snap(secret))));

    let mut other_verb = element("x");
    other_verb.verbs = vec![Verb::Increase];
    assert!(denied(&allow_all.decide(&press(), &snap(other_verb))));

    let mut stranger = element("x");
    stranger.app = "other".into();
    assert!(denied(&allow_all.decide(&press(), &snap(stranger))));

    let twice = Snapshot {
        elements: vec![element("x"), element("Delete")],
        truncated: false,
    };
    assert!(denied(&allow_all.decide(&press(), &twice)));

    assert!(denied(&allow_all.decide(&set("a"), &snap(element("x")))));
}

#[test]
fn text_entry_follows_the_table() {
    let ask = policy(&[], false);
    let auto = policy(&[], true);
    let snapshot = snap(field("Body"));
    assert_eq!(remembers(&ask.decide(&set("hi"), &snapshot)), Some(false));
    assert_eq!(auto.decide(&set("hi"), &snapshot), Decision::Allow);
    let longest = "é".repeat(MAX_TEXT_CHARS);
    assert_eq!(auto.decide(&set(&longest), &snapshot), Decision::Allow);
    assert!(denied(
        &auto.decide(&set(&format!("{longest}é")), &snapshot)
    ));

    for snapshot in [
        snap(field("")),
        snap(Element {
            window: " ".into(),
            ..field("Body")
        }),
        snap(field("B\u{200b}ody")),
        snap(field("Password")),
        snap(field("Send a message")),
        snap(Element {
            value: Some("key ghp_16C7e42F292c6912".into()),
            ..field("Body")
        }),
    ] {
        let decision = auto.decide(&set("hi"), &snapshot);
        assert_eq!(remembers(&decision), Some(false), "{snapshot:?}");
    }
    let decision = auto.decide(&set("key [redacted]"), &snap(field("Body")));
    assert_eq!(remembers(&decision), Some(false));
}

#[test]
fn a_session_is_only_offered_for_a_control_that_reads_uniquely() {
    let mut other = element("Item");
    other.id = "e2".into();
    let both = Snapshot {
        elements: vec![element("Item"), other],
        truncated: false,
    };
    let decision = policy(&[], false).decide(&press(), &both);
    assert_eq!(remembers(&decision), Some(false));
    assert_eq!(
        policy(&["Item"], false).decide(&press(), &both),
        Decision::Allow
    );
}

#[test]
fn replacing_text_that_was_cut_short_asks() {
    let mut body = field("Body");
    body.value = Some(format!("{}…", "a".repeat(1_999)));
    let decision = policy(&[], true).decide(&set("hi"), &snap(body));
    assert_eq!(remembers(&decision), Some(false));
    let mut short = field("Body");
    short.value = Some("Loading…".into());
    assert_eq!(
        policy(&[], true).decide(&set("hi"), &snap(short)),
        Decision::Allow
    );
}

#[test]
fn consequential_labels_always_ask() {
    for label in [
        "Send",
        "SEND NOW",
        "&Delete",
        "Se&nd",
        "_Send",
        "D_elete",
        "Delete…",
        "Delete...",
        "  Delete   all  ",
        "D e l e t e",
        "S.e.n.d",
        "De lete",
        "De\u{200b}lete",
        "De\u{ad}lete",
        "De\u{202e}lete",
        "De\u{301}lete",
        "Ｄｅｌｅｔｅ",
        "𝐃𝐞𝐥𝐞𝐭𝐞",
        "Ⓓⓔⓛⓔⓣⓔ",
        "Dеlete",
        "Ѕеnd",
        "ᴘᴀʏ",
        "sendButton",
        "btn_delete",
        "Move to Trash",
        "Sign out",
        "Log-In",
        "Check out",
        "Pay €5",
        "Install",
        "Authorise",
        "Authorize access",
        "Löschen",
        "LÖSCHEN",
        "Lo\u{308}schen",
        "Jetzt kaufen",
        "Zahlungspflichtig bestellen",
        "Supprimer",
        "S'abonner",
        "Mettre à jour",
        "Envoyer le message",
        "Eliminar",
        "Cerrar sesión",
        "Pagar",
        "删除",
        "立即支付",
        "送信する",
        "Удалить",
    ] {
        let decision = pressing(&[label], element(label));
        assert_eq!(remembers(&decision), Some(false), "{label:?}");
    }
}

#[test]
fn harmless_labels_are_not_flagged() {
    for label in [
        "7",
        "Open",
        "Close",
        "Back",
        "Forward",
        "Cancel",
        "Clear",
        "Save",
        "Search",
        "Address bar",
        "Design",
        "Sentence case",
        "Delta",
        "Payne's grey",
        "OK",
        "Bold",
        "Zoom in",
        "Fichier",
        "Ordner öffnen",
        "ファイルを開く",
        "PDFに変換",
        "Открыть",
        "Άνοιγμα",
        "Name™",
    ] {
        assert_eq!(
            pressing(&[label], element(label)),
            Decision::Allow,
            "{label:?}"
        );
    }
}

#[test]
fn disguised_or_unnamed_controls_are_never_auto_allowed() {
    for label in [
        "",
        "   ",
        "Оpen",
        "Οpen",
        "Ｏpen",
        "Op\u{200d}en",
        "Open\u{a0}file",
        "Open\n",
        "\u{1b}[31mOpen",
        "Open\u{fe0f}",
        "ɑbout",
    ] {
        let decision = pressing(&[label], element(label));
        assert_eq!(remembers(&decision), Some(false), "{label:?}");
    }
    for window in ["", "  ", "Саlculator", "Calc\u{202e}rotaluclac"] {
        let mut control = element("7");
        control.window = window.into();
        let decision = pressing(&["7"], control);
        assert_eq!(remembers(&decision), Some(false), "{window:?}");
    }
    let mut russian_page = element("7");
    russian_page.window = "Новости — Mozilla Firefox".into();
    assert_eq!(pressing(&["7"], russian_page), Decision::Allow);
}

#[test]
fn plain_affirmations_are_judged_by_their_window() {
    for (label, window) in [
        ("OK", "Delete 40 files?"),
        ("&Yes", "Confirm payment"),
        ("Continue", "Install software"),
        ("Ja", "Alles löschen?"),
    ] {
        let mut control = element(label);
        control.window = window.into();
        let decision = pressing(&[label], control);
        assert_eq!(remembers(&decision), Some(false), "{label} / {window}");
    }
}

#[test]
fn launching_and_opening_always_ask() {
    let policy = policy(&["calc"], true);
    let empty = Snapshot::default();
    let launch = |app: &str| policy.decide(&Action::Launch { app: app.into() }, &empty);
    assert_eq!(remembers(&launch("calc")), Some(false));
    for name in ["CALC", "calc ", "/usr/bin/kcalc", "bash", "", "calc;bash"] {
        assert!(denied(&launch(name)), "{name:?}");
    }
    let open = |url: &str| policy.decide(&Action::OpenUrl { url: url.into() }, &empty);
    assert_eq!(remembers(&open("https://example.com/a?b=c")), Some(false));
    assert!(denied(&open("file:///etc/passwd")));
}

#[test]
fn passive_actions_are_allowed_within_limits() {
    let policy = policy(&[], false);
    let decide = |action| policy.decide(&action, &Snapshot::default());
    assert_eq!(decide(Action::Wait { ms: MAX_WAIT_MS }), Decision::Allow);
    assert!(denied(&decide(Action::Wait {
        ms: MAX_WAIT_MS + 1
    })));
    let long = "a".repeat(MAX_TEXT_CHARS + 1);
    assert!(denied(&decide(Action::Ask {
        question: long.clone()
    })));
    assert!(denied(&decide(Action::Done { summary: long })));
    assert_eq!(
        decide(Action::Ask {
            question: "?".into()
        }),
        Decision::Allow
    );
    assert_eq!(
        decide(Action::Done {
            summary: "ok".into()
        }),
        Decision::Allow
    );
}

#[test]
fn good_addresses() {
    for url in [
        "https://example.com",
        "https://example.com/",
        "https://sub.example.co.uk:443/a/b?q=1&r=%20#frag",
        "https://xn.example.org",
        "https://example.com/@user",
        "https://a-b.example.de?x=https://other.example.net",
    ] {
        assert_eq!(validate_url(url), Ok(()), "{url}");
    }
    assert_eq!(host_of("https://good.com#@evil.com"), Ok("good.com"));
}

#[test]
fn url_tricks_are_rejected() {
    for url in [
        "",
        "https://",
        "https:///path",
        "https:example.com",
        "http://example.com",
        "HTTPS://example.com",
        " https://example.com",
        "https://example.com ",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,x",
        "ftp://example.com",
        "//example.com",
        "example.com",
        "https://user@example.com",
        "https://user:pw@example.com",
        "https://good.com%40evil.com",
        "https://good.com\\@evil.com",
        "https:\\\\example.com",
        "https://localhost",
        "https://LOCALHOST",
        "https://localhost.localdomain",
        "https://a.localhost/",
        "https://printer.local",
        "https://x.internal",
        "https://nas.lan",
        "https://router.home.arpa",
        "https://hidden.onion",
        "https://intranet",
        "https://127.0.0.1",
        "https://127.1",
        "https://2130706433",
        "https://0x7f.0.0.1",
        "https://0x7f000001",
        "https://017700000001",
        "https://0.0.0.0x1",
        "https://[::1]/",
        "https://[2001:db8::1]",
        "https://example.com:8443",
        "https://example.com:0443",
        "https://example.com:",
        "https://example.com:443:443",
        "https://example.com.",
        "https://.example.com",
        "https://a..com",
        "https://-a.com",
        "https://a-.com",
        "https://a_b.com",
        "https://example.c",
        "https://example.123",
        "https://exämple.com",
        "https://еxample.com",
        "https://example。com",
        "https://xn--e1afmkfd.com",
        "https://XN--e1afmkfd.com",
        "https://%31%32%37.com",
        "https://example.com/a b",
        "https://example.com/\n",
        "https://example.com/\t",
        "https://example.com/\0",
        "https://example.com/\u{202e}",
        "https://example.com/é",
        "https://example.com/%",
        "https://example.com/%zz",
        "https://example.com/<x>",
        "https://example.com/\"",
    ] {
        assert!(validate_url(url).is_err(), "{url:?}");
    }
    let long = format!("https://example.com/{}", "a".repeat(2048));
    assert!(validate_url(&long).is_err());
    let label = format!("https://{}.com", "a".repeat(64));
    assert!(validate_url(&label).is_err());
}

#[test]
fn random_addresses_never_slip_through() {
    const PIECES: &[&str] = &[
        "https://",
        "http://",
        "example",
        ".",
        "com",
        "localhost",
        "local",
        "127",
        "0x7f",
        ":",
        "443",
        "@",
        "/",
        "\\",
        "?",
        "#",
        "%",
        "2f",
        "xn--",
        "-",
        "[",
        "]",
        " ",
        "é",
    ];
    let mut rng = Rng::new(3);
    for _ in 0..40_000 {
        let url = rng.soup(PIECES, 10);
        if validate_url(&url).is_err() {
            continue;
        }
        assert!(url.is_ascii() && url.starts_with("https://"), "{url}");
        let host = host_of(&url).unwrap();
        assert!(
            host.contains('.') && !host.contains(['@', ':', '\\']),
            "{url}"
        );
        let end = host.rsplit('.').next().unwrap();
        assert!(end.chars().all(|c| c.is_ascii_alphabetic()), "{url}");
        assert!(!["local", "localhost"].contains(&end), "{url}");
    }
}

/// Restates the decision table independently: whatever is allowed must be in it.
#[test]
fn nothing_outside_the_table_is_ever_allowed() {
    const LABELS: &[&str] = &[
        "7",
        "OK",
        "Send",
        "",
        "Оk",
        "Delete",
        "Body",
        "a\u{200b}",
        "Password",
    ];
    const ROLES: &[Role] = &[Role::Button, Role::Text, Role::Secret, Role::Link];
    const VERBS: &[Verb] = &[Verb::Press, Verb::ShowMenu, Verb::Increase, Verb::Decrease];
    const WORDS: &[&str] = &[
        "calc",
        "bash",
        "https://example.com",
        "hi",
        "",
        "[redacted]",
    ];
    let mut rng = Rng::new(4);
    for _ in 0..30_000 {
        let auto_text = rng.chance(2);
        let policy = policy(&["7", "OK", "Send", "Delete"], auto_text);
        let mut control = element(rng.pick(LABELS));
        control.role = *rng.pick(ROLES);
        control.editable = rng.chance(2);
        control.enabled = !rng.chance(4);
        control.verbs = vec![*rng.pick(VERBS), *rng.pick(VERBS)];
        if rng.chance(8) {
            control.window = String::new();
        }
        if rng.chance(8) {
            control.app = "other".into();
        }
        let id = if rng.chance(6) { "e2" } else { "e1" }.to_owned();
        let word = (*rng.pick(WORDS)).to_owned();
        let action = match rng.below(7) {
            0 => Action::Control {
                element: id,
                verb: *rng.pick(VERBS),
            },
            1 => Action::SetText {
                element: id,
                text: word,
            },
            2 => Action::Launch { app: word },
            3 => Action::OpenUrl { url: word },
            4 => Action::Wait {
                ms: rng.below(10_000) as u32,
            },
            5 => Action::Ask { question: word },
            _ => Action::Done { summary: word },
        };
        if policy.decide(&action, &snap(control.clone())) != Decision::Allow {
            continue;
        }
        let usable = control.enabled
            && control.role != Role::Secret
            && control.app == "calc"
            && !control.window.is_empty()
            && ["7", "OK", "Body"].contains(&control.label.as_str());
        match &action {
            Action::Control { element, verb } => {
                assert!(usable && element == "e1" && *verb == Verb::Press);
                assert!(control.verbs.contains(verb));
                assert!(["7", "OK"].contains(&control.label.as_str()));
            }
            Action::SetText { element, text } => {
                assert!(usable && element == "e1" && auto_text && control.editable);
                assert!(!text.contains(MARK));
            }
            Action::Wait { ms } => assert!(*ms <= MAX_WAIT_MS),
            Action::Ask { .. } | Action::Done { .. } => {}
            Action::Launch { .. } | Action::OpenUrl { .. } => {
                unreachable!("{action:?} was allowed")
            }
        }
    }
}

#[test]
fn more_terminals_interpreters_and_authenticators_are_refused() {
    for exe in [
        "/usr/bin/putty",
        "/usr/bin/zutty",
        "/usr/bin/octave-gui",
        "/opt/yubico-authenticator/authenticator-helper",
        "/usr/bin/yubico-authenticator",
        "/usr/bin/keysmith",
    ] {
        assert!(
            Policy::forbidden_reason(&PathBuf::from(exe)).is_some(),
            "{exe}"
        );
    }
}

/// `&` is a mnemonic in "De&lete" but separates words in "Save&delete".
#[test]
fn a_label_joined_with_an_ampersand_is_still_consequential() {
    for label in [
        "Save&delete",
        "Download&install",
        "copy&send",
        "De&lete",
        "De&lete_all",
        "copy_&send",
    ] {
        let decision = pressing(&[], element(label));
        assert_eq!(remembers(&decision), Some(false), "{label:?}");
    }
}
