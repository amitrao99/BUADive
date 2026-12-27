//! Where Deskhand keeps its files, following the XDG base directory rules.

use std::ffi::OsString;
use std::path::PathBuf;

/// `$XDG_CONFIG_HOME/deskhand`, or `~/.config/deskhand`.
pub fn config_dir(env: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf, String> {
    base(env, "XDG_CONFIG_HOME", ".config").map(|p| p.join("deskhand"))
}

/// `$XDG_STATE_HOME/deskhand`, or `~/.local/state/deskhand`.
pub fn state_dir(env: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf, String> {
    base(env, "XDG_STATE_HOME", ".local/state").map(|p| p.join("deskhand"))
}

fn base(
    env: &dyn Fn(&str) -> Option<OsString>,
    variable: &str,
    fallback: &str,
) -> Result<PathBuf, String> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    // The XDG specification says relative values must be ignored.
    if let Some(path) = absolute(variable) {
        return Ok(path);
    }
    absolute("HOME")
        .map(|home| home.join(fallback))
        .ok_or_else(|| format!("neither {variable} nor HOME is set to an absolute path"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn absolute_xdg_values_win() {
        let env = env(&[
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_STATE_HOME", "/s"),
            ("HOME", "/h"),
        ]);
        assert_eq!(config_dir(&env), Ok(PathBuf::from("/c/deskhand")));
        assert_eq!(state_dir(&env), Ok(PathBuf::from("/s/deskhand")));
    }

    #[test]
    fn relative_and_empty_values_are_ignored() {
        let env = env(&[
            ("XDG_CONFIG_HOME", "relative"),
            ("XDG_STATE_HOME", ""),
            ("HOME", "/h"),
        ]);
        assert_eq!(config_dir(&env), Ok(PathBuf::from("/h/.config/deskhand")));
        assert_eq!(
            state_dir(&env),
            Ok(PathBuf::from("/h/.local/state/deskhand"))
        );
    }

    #[test]
    fn no_usable_home_is_an_error() {
        assert!(config_dir(&env(&[("HOME", "home")])).is_err());
        assert!(state_dir(&env(&[])).is_err());
    }
}
