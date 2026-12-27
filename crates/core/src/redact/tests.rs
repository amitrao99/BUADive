use super::*;
use crate::sanitize::testing::Rng;
use crate::types::Handle;

fn gone(secret: &str, text: &str) {
    let out = redact(text);
    assert!(!out.contains(secret), "{text:?} -> {out:?}");
    assert!(out.contains(MARK), "{text:?} -> {out:?}");
    assert_eq!(redact(&out), out, "not stable for {text:?}");
}

fn kept(text: &str) {
    assert_eq!(redact(text), text);
}

#[test]
fn private_key_blocks() {
    let key = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKC\n-----END RSA PRIVATE KEY-----";
    assert_eq!(redact(&format!("a\n{key}\nb")), format!("a\n{MARK}\nb"));
    gone("MIIEowIBAAKC", "-----BEGIN PRIVATE KEY-----\nMIIEowIBAAKC");
    gone(
        "b3BlbnNzaC1",
        "-----BEGIN OPENSSH PRIVATE KEY----- b3BlbnNzaC1",
    );
    gone(
        "lQOYBF",
        "-----BEGIN PGP PRIVATE KEY BLOCK-----\nlQOYBF\n-----END PGP PRIVATE KEY BLOCK-----",
    );
    gone(
        "AAAAB3",
        "---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\nAAAAB3",
    );
    // An END line for something else does not close the block.
    gone(
        "tail123",
        "-----BEGIN PRIVATE KEY-----\nx\n-----END CERTIFICATE-----\ntail123",
    );
    kept("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----");
}

#[test]
fn well_known_tokens() {
    for token in [
        "sk-proj-4f9aK2mQ7xZ1bN8c",
        "sk-abcdefghijklmnopqrst",
        "sk-ant-api03-AbCdEf123456",
        "ghp_16C7e42F292c6912E7710c838347Ae178B4a",
        "gho_16C7e42F292c6912",
        "ghs_16C7e42F292c6912",
        "ghu_16C7e42F292c6912",
        "github_pat_11ABCDEFG0abcdefghij",
        "glpat-xxxxxxxxxxxxxxxxxxxx",
        "xoxb-123456789012-abcdefghij",
        "xoxp-123456789012-abcdefghij",
        "AKIAIOSFODNN7EXAMPLE",
        "ASIAIOSFODNN7EXAMPLE",
        "AIzaSyA1234567890abcdefghijklmnopqrstu",
        "sk_live_4eC39HqLyjWZp",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.dozjgNryP4J3jVmNHl0w",
    ] {
        gone(token, &format!("key is {token} ok"));
        gone(token, &format!("({token})"));
        assert_eq!(redact(token), MARK, "{token}");
    }
}

#[test]
fn bearer_values() {
    gone("abc123def456", "Authorization: Bearer abc123def456");
    gone("abc123def456", "send Bearer abc123def456 now");
    gone("QWxhZGRpbjpvcGVu", "Authorization: Basic QWxhZGRpbjpvcGVu");
    kept("the bearer of responsibility");
    kept("Bearer Responsibility");
}

#[test]
fn key_value_pairs() {
    for text in [
        "password: hunter2",
        "Password=hunter2",
        "PASSWD : hunter2",
        "DB_PASSWORD=hunter2",
        "api_key=hunter2",
        "API key: hunter2",
        "apiKey = 'hunter2'",
        "\"password\": \"hunter2\"",
        "client_secret=hunter2",
        "AWS_SECRET_ACCESS_KEY=hunter2",
        "access_token: hunter2",
        "Passwort: hunter2",
        "Mot de passe : hunter2",
        "Contraseña: hunter2",
        "pwd=hunter2",
        "PIN: hunter2",
        "password => hunter2",
        "X-Api-Key: hunter2",
        "password:\thunter2",
    ] {
        gone("hunter2", text);
    }
    assert_eq!(redact("password: two words"), "password: [redacted] words");
    assert_eq!(
        redact("password = \"two words\""),
        "password = \"[redacted]\""
    );
    assert_eq!(
        redact("https://x.test/?token=abc&page=2"),
        "https://x.test/?token=[redacted]&page=2"
    );
    gone("tail", "password=head&tail");
    gone("xyz", "password: [redacted]xyz");
}

#[test]
fn url_passwords() {
    assert_eq!(
        redact("https://alice:s3cr3t@example.com/x"),
        "https://alice:[redacted]@example.com/x"
    );
    gone("s3cr3t", "postgres://u:s3cr3t@db:5432/app");
    gone("p@ss", "ftp://u:p@ss@host/");
    kept("https://example.com:8443/a@b");
    kept("mailto:someone@example.com");
    kept("https://user@example.com/");
}

#[test]
fn card_numbers() {
    for card in [
        "4111111111111111",
        "4111 1111 1111 1111",
        "4111-1111-1111-1111",
        "4222222222222",
        "5500005555555559",
        "2221000000000009",
        "378282246310005",
        "3782 822463 10005",
        "3056 930902 5904",
        "6011111111111117",
        "4111\u{a0}1111\u{a0}1111\u{a0}1111",
    ] {
        gone(card, &format!("card {card}."));
        gone(card, &format!("Card:{card} 12/27"));
    }
    gone(
        "4111 1111 1111 1111",
        "no 12345 4111 1111 1111 1111 123 end",
    );
    gone("4111111111111111", "7,4111111111111111,12/27");
}

#[test]
fn ordinary_text_survives() {
    for text in [
        "",
        "2026-12-27 17:24:03.123456",
        "20261227-153000",
        "1735300000000",
        "IMG_20261227_153000.jpg",
        "4111111111111112",
        "41111111111111111111111",
        "3.4111111111111111",
        "4111111111111111.5",
        "12345678",
        "1,234,567,890,123",
        "+44 20 7946 0958",
        "550e8400-e29b-41d4-a716-446655440000",
        "task-list and disk-usage-report",
        "risk-management-for-beginners",
        "sk-SK",
        "ASIAN markets",
        "secretary: Jane",
        "Change password",
        "Password:",
        "Time: 12:30",
        "tokens per minute = 10",
        "ΑΒΓ 日本語 🙂 e\u{301}",
        "eyJ.is.short",
    ] {
        kept(text);
    }
}

#[test]
fn the_mark_is_stable() {
    kept(MARK);
    kept("password: [redacted]");
    kept("Authorization: [redacted]");
    kept("https://a:[redacted]@b.com");
    kept("Bearer [redacted]");
}

fn element(role: Role, label: &str, value: Option<&str>) -> Element {
    Element {
        id: "e1".into(),
        app: "kmail".into(),
        role,
        label: label.into(),
        value: value.map(Into::into),
        verbs: vec![],
        editable: true,
        enabled: true,
        focused: false,
        checked: None,
        depth: 3,
        window: "token=abc123".into(),
        handle: Handle {
            bus_name: ":1.5".into(),
            path: "/a/1".into(),
        },
    }
}

#[test]
fn snapshots_lose_secrets_but_keep_identity() {
    let snapshot = Snapshot {
        elements: vec![
            element(Role::Secret, "Password", Some("hunter2")),
            element(Role::Text, "Password", Some("hunter2")),
            element(
                Role::Text,
                "Note ghp_16C7e42F292c6912",
                Some("password: x1"),
            ),
            element(Role::Text, "Subject", Some("hello")),
        ],
        truncated: true,
    };
    let clean = redact_snapshot(&snapshot);
    let values: Vec<_> = clean.elements.iter().map(|e| e.value.as_deref()).collect();
    assert_eq!(
        values,
        [
            None,
            Some(MARK),
            Some("password: [redacted]"),
            Some("hello")
        ]
    );
    assert_eq!(clean.elements[2].label, "Note [redacted]");
    assert!(clean.truncated);
    for (before, after) in snapshot.elements.iter().zip(&clean.elements) {
        assert_eq!(after.window, "token=[redacted]");
        assert_eq!(after.id, before.id);
        assert_eq!(after.handle, before.handle);
    }
}

#[test]
fn hostile_repetition_stays_cheap() {
    let start = std::time::Instant::now();
    for unit in [
        "pwd=",
        "password:",
        "eyJ",
        "eyJaaaaaaaa.aaaa.",
        "sk-",
        "-sk-a",
        "://a:",
        "Bearer ",
        "-----BEGIN ",
        "-----BEGIN PRIVATE KEY-----",
        "4111 ",
        "1-",
        "secret=\"",
    ] {
        let text = unit.repeat(100_000 / unit.len());
        let out = redact(&text);
        assert_eq!(redact(&out), out, "{unit}");
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(30));
}

#[test]
fn random_input_is_handled_and_stable() {
    const PIECES: &[&str] = &[
        "sk-",
        "sk-ant-",
        "ghp_",
        "github_pat_",
        "xoxb-",
        "AKIA",
        "AIza",
        "eyJ",
        "abcdEFGH1234",
        "Bearer ",
        "password",
        "pwd",
        "api_key",
        "token",
        "Authorization",
        ":",
        "=",
        " ",
        "\n",
        "\"",
        "'",
        "&",
        "?",
        "@",
        "://",
        "/",
        "#",
        ".",
        ",",
        "-",
        "_",
        "4111",
        "1111",
        "378282246310005",
        "12",
        "-----BEGIN ",
        "PRIVATE KEY",
        "-----",
        "-----END ",
        "[redacted]",
        "[",
        "]",
        "é",
        "日",
        "🙂",
        "\u{202e}",
    ];
    let mut rng = Rng::new(2);
    for _ in 0..20_000 {
        let text = rng.soup(PIECES, 24);
        let once = redact(&text);
        assert_eq!(redact(&once), once, "not stable for {text:?}");
    }
}

#[test]
fn passwords_named_in_other_languages_are_recognised() {
    for text in [
        "Senha: hunter2",
        "Пароль: hunter2",
        "密码: hunter2",
        "パスワード: hunter2",
        "비밀번호: hunter2",
        "Wachtwoord: hunter2",
        "Hasło: hunter2",
        "密码：hunter2",
        "パスワード ＝ hunter2",
        "Passcode: hunter2",
    ] {
        let out = redact(text);
        assert!(!out.contains("hunter2"), "{text:?} -> {out:?}");
    }
}

/// A "show password" toggle turns the field into an ordinary text field.
#[test]
fn a_visible_text_field_named_in_another_language_is_hidden() {
    for label in [
        "Senha",
        "Пароль",
        "密码",
        "パスワード",
        "비밀번호",
        "Wachtwoord",
    ] {
        let shown = redact_element(&element(Role::Text, label, Some("hunter2")));
        assert_eq!(shown.value.as_deref(), Some(MARK), "{label}");
    }
}

/// French typography puts a no-break space before the colon.
#[test]
fn a_no_break_space_before_the_colon_does_not_hide_the_key() {
    for text in [
        "Mot de passe\u{a0}: hunter2",
        "Mot de passe\u{202f}: hunter2",
        "Password\u{a0}: hunter2",
    ] {
        let out = redact(text);
        assert!(!out.contains("hunter2"), "{text:?} -> {out:?}");
    }
}

/// A passphrase is several words.
#[test]
fn a_passphrase_is_hidden_to_the_end_of_its_line() {
    let out = redact("Passphrase: correct horse battery staple");
    assert!(!out.contains("battery"), "{out:?}");
    assert!(!out.contains("horse"), "{out:?}");
    let out = redact("Seed phrase: abandon ability able\nNext line stays");
    assert_eq!(out, "Seed phrase: [redacted]\nNext line stays");
}
