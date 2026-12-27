//! A deliberately narrow reading of web addresses: plain https to a public name.

const MAX_URL_LEN: usize = 2048;
const MAX_HOST_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;

/// Top-level names that only mean something locally, or are reserved.
const LOCAL_NAMES: &[&str] = &[
    "localhost",
    "localdomain",
    "local",
    "internal",
    "intranet",
    "private",
    "corp",
    "home",
    "lan",
    "arpa",
    "test",
    "invalid",
    "example",
    "onion",
    "alt",
];

/// Accepts `https://` addresses of public DNS names and nothing else.
pub fn validate_url(url: &str) -> Result<(), String> {
    host_of(url).map(|_| ())
}

/// The host of an address that passes every check.
pub(crate) fn host_of(url: &str) -> Result<&str, String> {
    check_characters(url)?;
    let rest = url
        .strip_prefix("https://")
        .ok_or("only https:// addresses are opened")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err("the address contains a user name or password".to_owned());
    }
    if authority.contains(['[', ']']) {
        return Err("numeric IPv6 addresses are not opened".to_owned());
    }
    let host = match authority.split_once(':') {
        None => authority,
        Some((host, "443")) => host,
        Some(_) => return Err("only the standard https port is allowed".to_owned()),
    };
    check_host(host)?;
    Ok(host)
}

fn check_characters(url: &str) -> Result<(), String> {
    if url.len() > MAX_URL_LEN {
        return Err("the address is too long".to_owned());
    }
    if !url.chars().all(|c| c.is_ascii_graphic()) {
        return Err("the address contains spaces, control or non-ASCII characters".to_owned());
    }
    if url.contains(['\\', '"', '<', '>', '^', '`', '{', '|', '}']) {
        return Err("the address contains characters that do not belong in one".to_owned());
    }
    let bad_escape = url.split('%').skip(1).any(|part| {
        let mut digits = part.chars().take(2);
        !(digits.next().is_some_and(|c| c.is_ascii_hexdigit())
            && digits.next().is_some_and(|c| c.is_ascii_hexdigit()))
    });
    if bad_escape {
        return Err("the address has a broken percent escape".to_owned());
    }
    Ok(())
}

fn check_host(host: &str) -> Result<(), String> {
    if host.is_empty() || host.len() > MAX_HOST_LEN {
        return Err("the address has no usable host name".to_owned());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if !labels.iter().all(|label| is_label(label)) {
        return Err("the host name is not a plain DNS name".to_owned());
    }
    let (Some(last), true) = (labels.last(), labels.len() >= 2) else {
        return Err("the host name has no domain ending".to_owned());
    };
    // Requiring letters also excludes every numeric spelling of an IP address.
    if last.len() < 2 || !last.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err("numeric addresses are not opened".to_owned());
    }
    if LOCAL_NAMES.iter().any(|n| last.eq_ignore_ascii_case(n)) {
        return Err("local and reserved host names are not opened".to_owned());
    }
    Ok(())
}

fn is_label(label: &str) -> bool {
    let encoded = label
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("xn--"));
    (1..=MAX_LABEL_LEN).contains(&label.len())
        && !encoded
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}
