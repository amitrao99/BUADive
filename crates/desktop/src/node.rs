//! Reading one control. The snapshot and the check made just before acting both go
//! through `read`, so they cannot disagree about what a control is.

use std::hash::{DefaultHasher, Hash, Hasher};

use deskhand_core::Role;

use crate::bus::{ACCESSIBLE, ACTION, Bus, CallError, EDITABLE_TEXT, Obj, TEXT, VALUE};
use crate::map::{self, ActionRef, MAX_LABEL_CHARS, MAX_VALUE_CHARS, States, state};

const MAX_ACTIONS: i32 = 16;
const MAX_LABEL_TARGETS: usize = 4;
const RELATION_LABELLED_BY: u32 = 2;
/// Longest contents, in characters, that are read in full to tell whether they
/// changed. Longer ones are never overwritten.
const MAX_CHECKED_CHARS: i32 = 100_000;

/// Everything an editable control holds, including what is cut from its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Contents {
    count: i32,
    hash: u64,
}

/// What a control looked like when read.
pub(crate) enum Reading {
    /// Invisible or destroyed: neither it nor its children are of interest.
    Hidden,
    /// Not on screen itself; its children are still examined.
    OffScreen,
    Shown(Box<Node>),
}

pub(crate) struct Node {
    pub role: Role,
    pub label: String,
    /// Hash of the label before it was cut.
    pub label_hash: u64,
    pub value: Option<String>,
    pub actions: Vec<ActionRef>,
    pub editable: bool,
    pub enabled: bool,
    pub focused: bool,
    pub checked: Option<bool>,
    pub has_text: bool,
    /// Only for editable text that could be read completely.
    pub contents: Option<Contents>,
    /// A terminal: listed by name at most, with nothing inside it examined.
    pub terminal: bool,
}

/// Roles whose insides are never examined.
fn is_closed(raw_role: u32) -> bool {
    matches!(raw_role, map::role::PASSWORD_TEXT | map::role::TERMINAL)
}

/// An answer that may be missing without spoiling the whole control. A timeout is
/// still an error: the application must not be asked anything further.
fn optional<T>(result: Result<T, CallError>) -> Result<Option<T>, CallError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(CallError::Timeout) => Err(CallError::Timeout),
        Err(CallError::Failed(_)) => Ok(None),
    }
}

/// `top_level` is true for direct children of the application object.
pub(crate) fn read(bus: &Bus, obj: Obj<'_>, top_level: bool) -> Result<Reading, CallError> {
    let states = bus.states(obj)?;
    if states.has(state::DEFUNCT) || !states.has(state::VISIBLE) {
        return Ok(Reading::Hidden);
    }
    if !states.has(state::SHOWING) {
        // Nothing inside a secret or a terminal is looked at, whatever it claims.
        return Ok(if is_closed(bus.role(obj)?) {
            Reading::Hidden
        } else {
            Reading::OffScreen
        });
    }

    let raw_role = bus.role(obj)?;
    if raw_role == map::role::TERMINAL {
        return terminal(bus, obj, states);
    }
    let interfaces = bus.interfaces(obj)?;
    let has = |wanted: &str| interfaces.iter().any(|i| i == wanted);
    let has_text = has(TEXT);
    let has_value = has(VALUE);
    let has_editable = has(EDITABLE_TEXT);

    // Decide whether this is a secret before anything could ask for its contents.
    // If the attributes of a control with contents cannot be read, the error
    // propagates and the control is left out.
    let secret = raw_role == map::role::PASSWORD_TEXT
        || ((has_text || has_value || has_editable)
            && map::attributes_mark_secret(&bus.attributes(obj)?));
    let role = if secret {
        Role::Secret
    } else {
        map::map_role(raw_role, top_level)
    };

    let full_label = label(bus, obj, role)?;
    let label = map::clip(&full_label, MAX_LABEL_CHARS);

    let editable =
        !secret && has_editable && states.has(state::EDITABLE) && !states.has(state::READ_ONLY);

    // A secret control is neither operated nor read.
    let (actions, value, contents) = if secret {
        (Vec::new(), None, None)
    } else {
        let actions = if has(ACTION) {
            actions(bus, obj)?
        } else {
            Vec::new()
        };
        let (value, contents) = if has_text {
            text_value(bus, obj, editable)?
        } else if has_value {
            let number = optional(bus.float_property(obj, VALUE, "CurrentValue"))?
                .filter(|v| v.is_finite())
                .map(|v| map::clip(&v.to_string(), MAX_VALUE_CHARS));
            (number, None)
        } else {
            (None, None)
        };
        (actions, value.filter(|v| editable || *v != label), contents)
    };

    Ok(Reading::Shown(Box::new(Node {
        role,
        label,
        label_hash: hash(&full_label),
        value,
        actions,
        editable,
        enabled: states.enabled(),
        focused: states.has(state::FOCUSED),
        checked: if secret {
            None
        } else {
            map::checked(raw_role, states)
        },
        has_text,
        contents,
        terminal: false,
    })))
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// A terminal is a command line. Beyond its name nothing is asked of it: not its
/// text, its actions or its interfaces.
fn terminal(bus: &Bus, obj: Obj<'_>, states: States) -> Result<Reading, CallError> {
    let full_label = label(bus, obj, Role::Other)?;
    Ok(Reading::Shown(Box::new(Node {
        role: Role::Other,
        label: map::clip(&full_label, MAX_LABEL_CHARS),
        label_hash: hash(&full_label),
        value: None,
        actions: Vec::new(),
        editable: false,
        enabled: states.enabled(),
        focused: states.has(state::FOCUSED),
        checked: None,
        has_text: false,
        contents: None,
        terminal: true,
    })))
}

/// Name, else description, else the name of the control that labels this one.
fn label(bus: &Bus, obj: Obj<'_>, role: Role) -> Result<String, CallError> {
    let name = bus.string_property(obj, ACCESSIBLE, "Name")?;
    if !name.is_empty() {
        return Ok(name);
    }
    if let Some(description) = optional(bus.string_property(obj, ACCESSIBLE, "Description"))?
        && !description.is_empty()
    {
        return Ok(description);
    }
    // Anonymous boxes are common and are never labelled by anything useful.
    if role == Role::Other {
        return Ok(String::new());
    }
    let relations = optional(bus.relations(obj))?.unwrap_or_default();
    let targets = relations
        .iter()
        .filter(|(kind, _)| *kind == RELATION_LABELLED_BY)
        .flat_map(|(_, targets)| targets)
        // Never follow a reference into another connection.
        .filter(|(owner, path)| owner == obj.bus_name && path.as_str() != obj.path)
        .take(MAX_LABEL_TARGETS);
    for (_, path) in targets {
        let target = Obj {
            bus_name: obj.bus_name,
            path: path.as_str(),
        };
        if let Some(name) = optional(bus.string_property(target, ACCESSIBLE, "Name"))?
            && !name.is_empty()
        {
            return Ok(name);
        }
    }
    Ok(String::new())
}

fn actions(bus: &Bus, obj: Obj<'_>) -> Result<Vec<ActionRef>, CallError> {
    let count = optional(bus.int_property(obj, ACTION, "NActions"))?
        .unwrap_or(0)
        .min(MAX_ACTIONS);
    let mut names = Vec::new();
    for index in 0..count {
        // Positions must be kept, so an unreadable name becomes an unknown one.
        names.push(optional(bus.action_name(obj, index))?.unwrap_or_default());
    }
    Ok(map::pick_actions(&names))
}

/// The value to show and, for editable text short enough to read completely, a
/// fingerprint of all of it.
fn text_value(
    bus: &Bus,
    obj: Obj<'_>,
    editable: bool,
) -> Result<(Option<String>, Option<Contents>), CallError> {
    let Some(count) = optional(bus.int_property(obj, TEXT, "CharacterCount"))? else {
        return Ok((None, None));
    };
    let whole = editable && count <= MAX_CHECKED_CHARS;
    let contents = |text: &str| {
        whole.then(|| Contents {
            count,
            hash: hash(text),
        })
    };
    if count <= 0 {
        return Ok((editable.then(String::new), contents("")));
    }
    let end = if whole {
        count
    } else {
        // One more than the limit, so that `clip` can tell that something was cut.
        i32::try_from(MAX_VALUE_CHARS + 1).map_or(count, |most| count.min(most))
    };
    let Some(text) = optional(bus.text(obj, 0, end))? else {
        return Ok((None, None));
    };
    Ok((Some(map::clip(&text, MAX_VALUE_CHARS)), contents(&text)))
}
