//! Pure translation from raw AT-SPI data to the types in `deskhand_core`.
//! Nothing here performs I/O.

use std::collections::HashMap;

use deskhand_core::{Role, Verb};

/// Longest label, in characters, including the marker added when it is cut.
pub(crate) const MAX_LABEL_CHARS: usize = 200;
/// Longest value, in characters, including the marker added when it is cut.
pub(crate) const MAX_VALUE_CHARS: usize = 2_000;

/// `AtspiRole` numbers used here.
pub(crate) mod role {
    pub const ACCELERATOR_LABEL: u32 = 1;
    pub const ALERT: u32 = 2;
    pub const CHECK_BOX: u32 = 7;
    pub const CHECK_MENU_ITEM: u32 = 8;
    pub const COLOR_CHOOSER: u32 = 9;
    pub const COMBO_BOX: u32 = 11;
    pub const DIAL: u32 = 15;
    pub const DIALOG: u32 = 16;
    pub const FILE_CHOOSER: u32 = 19;
    pub const FONT_CHOOSER: u32 = 22;
    pub const FRAME: u32 = 23;
    pub const INTERNAL_FRAME: u32 = 28;
    pub const LABEL: u32 = 29;
    pub const LIST_ITEM: u32 = 32;
    pub const MENU: u32 = 33;
    pub const MENU_ITEM: u32 = 35;
    pub const PAGE_TAB: u32 = 37;
    pub const PASSWORD_TEXT: u32 = 40;
    pub const POPUP_MENU: u32 = 41;
    pub const PUSH_BUTTON: u32 = 43;
    pub const RADIO_BUTTON: u32 = 44;
    pub const RADIO_MENU_ITEM: u32 = 45;
    pub const SLIDER: u32 = 51;
    pub const SPIN_BUTTON: u32 = 52;
    pub const STATUS_BAR: u32 = 54;
    pub const TABLE_CELL: u32 = 56;
    pub const TEAROFF_MENU_ITEM: u32 = 59;
    pub const TERMINAL: u32 = 60;
    pub const TEXT: u32 = 61;
    pub const TOGGLE_BUTTON: u32 = 62;
    pub const WINDOW: u32 = 69;
    pub const PARAGRAPH: u32 = 73;
    pub const EDITBAR: u32 = 77;
    pub const ENTRY: u32 = 79;
    pub const CAPTION: u32 = 81;
    pub const DOCUMENT_FRAME: u32 = 82;
    pub const HEADING: u32 = 83;
    pub const LINK: u32 = 88;
    pub const TREE_ITEM: u32 = 91;
    pub const DOCUMENT_SPREADSHEET: u32 = 92;
    pub const DOCUMENT_EMAIL: u32 = 96;
    pub const NOTIFICATION: u32 = 101;
    pub const INFO_BAR: u32 = 102;
    pub const STATIC: u32 = 116;
    pub const PUSH_BUTTON_MENU: u32 = 129;
}

/// `AtspiStateType` bit numbers used here.
pub(crate) mod state {
    pub const CHECKED: u32 = 4;
    pub const DEFUNCT: u32 = 6;
    pub const EDITABLE: u32 = 7;
    pub const ENABLED: u32 = 8;
    pub const FOCUSED: u32 = 12;
    pub const PRESSED: u32 = 20;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
    pub const CHECKABLE: u32 = 41;
    pub const READ_ONLY: u32 = 43;
}

/// The state set as AT-SPI sends it: an array of 32-bit words, lowest first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct States(u64);

impl States {
    pub fn from_words(words: &[u32]) -> Self {
        let low = words.first().copied().unwrap_or(0);
        let high = words.get(1).copied().unwrap_or(0);
        Self(u64::from(low) | (u64::from(high) << 32))
    }

    pub fn has(self, bit: u32) -> bool {
        self.0.checked_shr(bit).is_some_and(|v| v & 1 == 1)
    }

    pub fn enabled(self) -> bool {
        self.has(state::ENABLED) && self.has(state::SENSITIVE)
    }
}

/// Maps a role number. `top_level` is true for direct children of the application:
/// toolkits also report plain nested boxes as "frame", which are not windows.
pub(crate) fn map_role(raw: u32, top_level: bool) -> Role {
    match raw {
        role::WINDOW | role::INTERNAL_FRAME => Role::Window,
        role::FRAME if top_level => Role::Window,
        role::DIALOG | role::ALERT => Role::Dialog,
        role::FILE_CHOOSER | role::COLOR_CHOOSER | role::FONT_CHOOSER if top_level => Role::Dialog,
        role::PUSH_BUTTON | role::TOGGLE_BUTTON | role::PUSH_BUTTON_MENU => Role::Button,
        role::CHECK_BOX => Role::CheckBox,
        role::RADIO_BUTTON => Role::RadioButton,
        role::COMBO_BOX => Role::ComboBox,
        role::MENU_ITEM
        | role::CHECK_MENU_ITEM
        | role::RADIO_MENU_ITEM
        | role::TEAROFF_MENU_ITEM => Role::MenuItem,
        role::MENU | role::POPUP_MENU => Role::Menu,
        role::PAGE_TAB => Role::Tab,
        role::LIST_ITEM | role::TABLE_CELL | role::TREE_ITEM => Role::ListItem,
        role::LINK => Role::Link,
        // Not `TERMINAL`: a command line is never read, operated or written.
        role::TEXT | role::ENTRY | role::EDITBAR | role::PARAGRAPH => Role::Text,
        role::PASSWORD_TEXT => Role::Secret,
        role::LABEL
        | role::STATIC
        | role::CAPTION
        | role::ACCELERATOR_LABEL
        | role::STATUS_BAR
        | role::NOTIFICATION
        | role::INFO_BAR => Role::Label,
        role::SLIDER | role::DIAL | role::SPIN_BUTTON => Role::Slider,
        role::HEADING => Role::Heading,
        role::DOCUMENT_FRAME | role::DOCUMENT_SPREADSHEET..=role::DOCUMENT_EMAIL => Role::Document,
        _ => Role::Other,
    }
}

/// Whether object attributes say the control holds a password. Only ever makes a
/// control more restricted.
pub(crate) fn attributes_mark_secret(attributes: &HashMap<String, String>) -> bool {
    attributes.iter().any(|(key, value)| {
        let key = key.to_ascii_lowercase();
        let value = value.to_ascii_lowercase();
        let typed = matches!(
            key.as_str(),
            "text-input-type"
                | "input-type"
                | "type"
                | "input-purpose"
                | "text-input-purpose"
                | "xml-roles"
        ) && value
            .split([' ', ';'])
            .any(|t| matches!(t, "password" | "passwordbox" | "pin"));
        typed || (key.contains("password") && value != "false")
    })
}

/// The verb an action stands for and how strongly it is preferred when a control
/// offers several names for the same verb (lower is better).
fn classify_action(name: &str) -> Option<(Verb, u8)> {
    let name = name.to_ascii_lowercase();
    Some(match name.as_str() {
        // "click" before "press": some toolkits' "press" only holds the button down.
        "click" => (Verb::Press, 0),
        "press" => (Verb::Press, 1),
        "activate" => (Verb::Press, 2),
        "toggle" => (Verb::Press, 3),
        "jump" => (Verb::Press, 4),
        "select" => (Verb::Press, 5),
        "check" => (Verb::Press, 6),
        "showmenu" => (Verb::ShowMenu, 0),
        "expand" => (Verb::ShowMenu, 1),
        "increase" => (Verb::Increase, 0),
        "decrease" => (Verb::Decrease, 0),
        _ => return None,
    })
}

/// The action chosen to carry out one verb.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionRef {
    pub verb: Verb,
    pub index: i32,
    /// Exactly as the application reported it.
    pub name: String,
}

/// Picks one action per verb from the names at indices 0, 1, ...; unknown names
/// (including `SetFocus`) are not exposed.
pub(crate) fn pick_actions(names: &[String]) -> Vec<ActionRef> {
    [Verb::Press, Verb::ShowMenu, Verb::Increase, Verb::Decrease]
        .into_iter()
        .filter_map(|wanted| {
            (0i32..)
                .zip(names)
                .filter_map(|(index, name)| {
                    let (verb, rank) = classify_action(name)?;
                    (verb == wanted).then_some((rank, index, name))
                })
                .min_by_key(|(rank, index, _)| (*rank, *index))
                .map(|(_, index, name)| ActionRef {
                    verb: wanted,
                    index,
                    name: name.clone(),
                })
        })
        .collect()
}

/// Cuts a string to `max` characters. A cut string ends with `…`, so that nothing
/// is shortened without saying so.
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().nth(max).is_none() {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The checked state, or `None` for controls that do not have one.
pub(crate) fn checked(raw_role: u32, states: States) -> Option<bool> {
    let on = states.has(state::CHECKED);
    match raw_role {
        role::TOGGLE_BUTTON => Some(on || states.has(state::PRESSED)),
        role::CHECK_BOX | role::CHECK_MENU_ITEM | role::RADIO_BUTTON | role::RADIO_MENU_ITEM => {
            Some(on)
        }
        _ => states.has(state::CHECKABLE).then_some(on),
    }
}

/// Whether a showing control is worth listing. Containers without a name, value or
/// action are walked through but not listed.
pub(crate) fn worth_listing(
    role: Role,
    has_label: bool,
    has_value: bool,
    has_verbs: bool,
    editable: bool,
) -> bool {
    match role {
        Role::Window
        | Role::Dialog
        | Role::Secret
        | Role::Button
        | Role::CheckBox
        | Role::RadioButton
        | Role::ComboBox
        | Role::MenuItem
        | Role::Tab
        | Role::Slider => true,
        Role::Menu
        | Role::ListItem
        | Role::Link
        | Role::Text
        | Role::Label
        | Role::Heading
        | Role::Document
        | Role::Other => has_label || has_value || has_verbs || editable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn states_span_both_words() {
        let s = States::from_words(&[1 << state::SHOWING, 1 << (state::CHECKABLE - 32)]);
        assert!(s.has(state::SHOWING));
        assert!(s.has(state::CHECKABLE));
        assert!(!s.has(state::VISIBLE));
        assert!(!s.has(200));
        assert_eq!(States::from_words(&[]), States::default());
        assert!(!States::from_words(&[1 << state::ENABLED]).enabled());
        assert!(States::from_words(&[(1 << state::ENABLED) | (1 << state::SENSITIVE)]).enabled());
    }

    #[test]
    fn roles_map() {
        assert_eq!(map_role(role::PASSWORD_TEXT, false), Role::Secret);
        assert_eq!(map_role(role::PUSH_BUTTON, false), Role::Button);
        assert_eq!(map_role(role::FRAME, true), Role::Window);
        assert_eq!(map_role(role::FRAME, false), Role::Other);
        assert_eq!(map_role(role::DIALOG, false), Role::Dialog);
        assert_eq!(map_role(94, false), Role::Document);
        assert_eq!(map_role(role::TERMINAL, false), Role::Other);
        assert_eq!(map_role(u32::MAX, true), Role::Other);
    }

    #[test]
    fn password_attributes() {
        let attrs = |k: &str, v: &str| HashMap::from([(k.to_owned(), v.to_owned())]);
        assert!(attributes_mark_secret(&attrs(
            "text-input-type",
            "password"
        )));
        assert!(attributes_mark_secret(&attrs("Input-Type", "PIN")));
        assert!(attributes_mark_secret(&attrs("is-password", "true")));
        assert!(!attributes_mark_secret(&attrs("is-password", "false")));
        assert!(!attributes_mark_secret(&attrs("id", "password")));
        assert!(!attributes_mark_secret(&attrs("text-input-type", "email")));
        assert!(!attributes_mark_secret(&HashMap::new()));
    }

    #[test]
    fn verbs_from_kde_qt5_names() {
        let picked = pick_actions(&names(&["SetFocus", "Toggle", "Press", "ShowMenu"]));
        let got: Vec<_> = picked.iter().map(|a| (a.verb, a.index)).collect();
        assert_eq!(got, vec![(Verb::Press, 2), (Verb::ShowMenu, 3)]);
        let picked = pick_actions(&names(&["Increase", "Decrease"]));
        assert_eq!(picked.len(), 2);
        assert!(pick_actions(&names(&["SetFocus", "delete-everything", ""])).is_empty());
        let picked = pick_actions(&names(&["press", "release", "click"]));
        assert_eq!(picked.first().map(|a| a.index), Some(2));
    }

    #[test]
    fn clipping_marks_the_cut() {
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("abcd", 3), "ab…");
        assert_eq!(clip(&"é".repeat(5_000), 200).chars().count(), 200);
    }

    #[test]
    fn checked_only_where_it_means_something() {
        let none = States::default();
        let on = States::from_words(&[1 << state::CHECKED]);
        assert_eq!(checked(role::CHECK_BOX, none), Some(false));
        assert_eq!(checked(role::CHECK_BOX, on), Some(true));
        assert_eq!(checked(role::PUSH_BUTTON, on), None);
        let checkable = States::from_words(&[0, 1 << (state::CHECKABLE - 32)]);
        assert_eq!(checked(role::PUSH_BUTTON, checkable), Some(false));
    }

    #[test]
    fn nameless_fillers_are_not_listed() {
        assert!(!worth_listing(Role::Other, false, false, false, false));
        assert!(worth_listing(Role::Other, true, false, false, false));
        assert!(worth_listing(Role::Window, false, false, false, false));
        assert!(worth_listing(Role::Secret, false, false, false, false));
        assert!(!worth_listing(Role::Text, false, false, false, false));
    }
}
