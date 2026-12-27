//! Reads the CLI's reply, strictly. A plan is taken only from the schema-checked
//! `structured_output` of a successful result that shows no tool use. Error texts
//! never repeat model output or anything from the prompt.

use crate::Login;
use crate::process::Output;
use deskhand_core::types::{Action, MAX_ACTIONS_PER_PLAN, MAX_WAIT_MS, Plan, PlannerError};
use serde::Deserialize;
use serde_json::Value;

const MAX_ERROR_CHARS: usize = 200;
const SIGN_IN: &str = "Claude Code is not signed in; run `claude` and use /login";

/// The fields of the CLI's result object that matter; it has many more.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    subtype: String,
    is_error: Option<bool>,
    api_error_status: Option<Value>,
    api_error_type: Option<Value>,
    stop_reason: Option<Value>,
    result: Option<Value>,
    structured_output: Option<Value>,
    permission_denials: Option<Value>,
    usage: Option<Value>,
    #[serde(rename = "modelUsage")]
    model_usage: Option<Value>,
    subagent_stats: Option<Value>,
}

/// One printable line of at most [`MAX_ERROR_CHARS`] characters.
fn clip(text: &str) -> String {
    text.trim()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ERROR_CHARS)
        .collect()
}

/// A short identifier such as `rate_limit_error`; anything else is dropped.
fn identifier(text: &str) -> &str {
    let plain = text.len() <= 60 && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    if plain { text } else { "" }
}

fn mentions(text: &str, phrases: &[&str]) -> bool {
    let text = text.to_ascii_lowercase();
    phrases.iter().any(|p| text.contains(p))
}

const AUTH_PHRASES: &[&str] = &[
    "not logged in",
    "please run /login",
    "failed to authenticate",
];
const LIMIT_PHRASES: &[&str] = &[
    "usage limit",
    "hit your limit",
    "limit reached",
    "out of extra",
];

impl Envelope {
    fn refused(&self) -> bool {
        self.stop_reason.as_ref().and_then(Value::as_str) == Some("refusal")
    }

    /// Classifies a failed result, by structured fields first.
    fn failure(&self) -> PlannerError {
        if self.refused() {
            return PlannerError::Refused("the request was refused".into());
        }
        let status = self.api_error_status.as_ref().and_then(Value::as_u64);
        let api_type = self.api_error_type.as_ref().and_then(Value::as_str);
        let api_type = identifier(api_type.unwrap_or_default());
        let subtype = identifier(&self.subtype);
        let result = self.result.as_ref().and_then(Value::as_str);
        let result = result.unwrap_or_default();
        // With no output from the model, the text is the CLI's or the API's own.
        let no_output = self.usage.as_ref().map(|u| &u["output_tokens"]) == Some(&0.into());
        let said = |fallback: &str| {
            let text = if no_output {
                clip(result)
            } else {
                String::new()
            };
            if text.is_empty() {
                fallback.to_owned()
            } else {
                text
            }
        };
        let auth = || PlannerError::Auth(said(SIGN_IN));
        let limit = || PlannerError::Limit(said("no more requests are allowed for now"));

        match (status, api_type) {
            (Some(401 | 403), _) | (_, "authentication_error" | "permission_error") => {
                return auth();
            }
            (Some(402 | 429), _) | (_, "rate_limit_error" | "billing_error") => return limit(),
            // Usually a model that does not exist or is not in the user's plan.
            (Some(404), _) => return PlannerError::Other(said("the model was not found")),
            _ => {}
        }
        match subtype {
            "error_max_budget_usd" => return limit(),
            "error_max_structured_output_retries" => {
                return PlannerError::Invalid("the model could not produce a valid plan".into());
            }
            _ => {}
        }
        if status.is_none() && no_output {
            if mentions(result, AUTH_PHRASES) {
                return auth();
            }
            if mentions(result, LIMIT_PHRASES) {
                return limit();
            }
        }
        let status = status.map_or_else(|| "no status".to_owned(), |s| format!("status {s}"));
        PlannerError::Other(format!(
            "claude reported an error ({subtype}, {status}, {api_type})"
        ))
    }

    /// The only tool in play is the one that carries the structured output.
    fn check_no_tool_use(&self) -> Result<(), PlannerError> {
        let zero = |v: &Value| v.as_u64() == Some(0);
        let absent_or_zero = |v: &Value| v.is_null() || zero(v);
        let denials = self.permission_denials.as_ref().and_then(Value::as_array);
        let server = self.usage.as_ref().map(|u| &u["server_tool_use"]);
        let server = server.and_then(Value::as_object);
        let models = self.model_usage.as_ref().and_then(Value::as_object);
        let clean = denials.is_some_and(Vec::is_empty)
            && server.is_some_and(|s| s.values().all(zero))
            && models.is_none_or(|m| {
                m.values().all(|u| {
                    absent_or_zero(&u["webSearchRequests"])
                        && absent_or_zero(&u["webFetchRequests"])
                })
            })
            && self
                .subagent_stats
                .as_ref()
                .is_none_or(|s| absent_or_zero(&s["spawned"]));
        if clean {
            Ok(())
        } else {
            Err(PlannerError::Other(
                "the reply does not show that no tool was used".into(),
            ))
        }
    }
}

/// An error for a run that produced no result object.
fn broken(output: &Output) -> PlannerError {
    if output.status.success() {
        return PlannerError::Invalid("the reply was not a JSON result object".into());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if mentions(&stdout, AUTH_PHRASES) || mentions(&stderr, AUTH_PHRASES) {
        return PlannerError::Auth(SIGN_IN.into());
    }
    // Only the CLI's complaints about its arguments, which hold nothing private.
    let usage = stderr.lines().find(|l| l.starts_with("error: "));
    let detail = usage.map_or_else(String::new, |l| format!(": {}", clip(l)));
    PlannerError::Other(format!("claude failed ({}){detail}", output.status))
}

pub(crate) fn plan(output: &Output) -> Result<Plan, PlannerError> {
    let Ok(envelope) = serde_json::from_slice::<Envelope>(&output.stdout) else {
        return Err(broken(output));
    };
    if envelope.kind != "result" {
        return Err(broken(output));
    }
    if envelope.is_error != Some(false) || envelope.subtype != "success" || envelope.refused() {
        return Err(envelope.failure());
    }
    if !output.status.success() {
        return Err(broken(output));
    }
    envelope.check_no_tool_use()?;

    let invalid = |why: &str| PlannerError::Invalid(why.to_owned());
    let Some(structured) = envelope.structured_output else {
        return Err(invalid("there was no structured output"));
    };
    // The serde message is withheld: it can quote what the model wrote.
    let plan: Plan = serde_json::from_value(structured)
        .map_err(|_| invalid("the structured output is not a plan"))?;
    if !(1..=MAX_ACTIONS_PER_PLAN).contains(&plan.actions.len()) {
        return Err(invalid("the plan has no actions or too many"));
    }
    let too_long = |a: &Action| matches!(a, Action::Wait { ms } if *ms > MAX_WAIT_MS);
    if plan.actions.iter().any(too_long) {
        return Err(invalid("a wait is too long"));
    }
    Ok(plan)
}

pub(crate) fn version(output: &Output) -> Result<String, PlannerError> {
    let version = clip(&String::from_utf8_lossy(&output.stdout));
    if output.status.success() && !version.is_empty() {
        Ok(version)
    } else {
        Err(PlannerError::Other(format!(
            "claude --version failed ({})",
            output.status
        )))
    }
}

/// Sign-in methods that draw on a Claude subscription. Anything unknown is treated
/// as possibly billed per use.
const SUBSCRIPTION_METHODS: &[&str] = &["claude.ai", "oauth_token"];

pub(crate) fn login(output: &Output) -> Result<Login, PlannerError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        logged_in: bool,
        #[serde(default)]
        auth_method: String,
        #[serde(default)]
        api_provider: String,
    }
    // The exit status is not checked: it is non-zero when signed out.
    let status: Status = serde_json::from_slice(&output.stdout)
        .map_err(|_| PlannerError::Other("claude did not report how it is signed in".into()))?;
    if !status.logged_in {
        return Ok(Login::SignedOut);
    }
    let method = status.auth_method.as_str();
    if status.api_provider == "firstParty" && SUBSCRIPTION_METHODS.contains(&method) {
        return Ok(Login::Subscription);
    }
    let plain = method.len() <= 40
        && method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    Ok(Login::Other(if plain { method } else { "" }.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::types::Verb;
    use serde_json::json;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    /// The shape printed by CLI 2.1.358 on success.
    fn success() -> Value {
        json!({
            "type": "result", "subtype": "success", "is_error": false,
            "api_error_status": null, "stop_reason": "tool_use", "num_turns": 2,
            "result": "{}", "permission_denials": [],
            "usage": {"output_tokens": 82,
                      "server_tool_use": {"web_search_requests": 0, "web_fetch_requests": 0}},
            "modelUsage": {"claude-sonnet": {"webSearchRequests": 0}},
            "subagent_stats": {"spawned": 0},
            "structured_output": {"note": "n", "actions": [
                {"type": "control", "element": "e1", "verb": "press"}]},
        })
    }

    fn with(changes: Value) -> Value {
        let mut reply = success();
        for (key, value) in changes.as_object().unwrap() {
            reply[key] = value.clone();
        }
        reply
    }

    /// The shape printed by CLI 2.1.358 when the API rejects a request.
    fn failed(status: Value, api_type: &str, result: &str) -> Value {
        with(json!({
            "is_error": true, "api_error_status": status, "api_error_type": api_type,
            "stop_reason": "stop_sequence", "result": result, "structured_output": null,
            "usage": {"output_tokens": 0},
        }))
    }

    fn read(reply: &Value) -> Result<Plan, PlannerError> {
        plan(&output(0, &reply.to_string(), ""))
    }

    fn error(reply: &Value) -> PlannerError {
        read(reply).unwrap_err()
    }

    #[test]
    fn only_known_subscription_logins_count_as_one() {
        let read = |status: Value| login(&output(0, &status.to_string(), "")).unwrap();
        let first_party = |method: &str| {
            json!({"loggedIn": true, "authMethod": method, "apiProvider": "firstParty",
                   "email": "someone@example.com"})
        };
        assert_eq!(read(first_party("claude.ai")), Login::Subscription);
        assert_eq!(
            read(first_party("api_key")),
            Login::Other("api_key".to_owned())
        );
        assert_eq!(read(first_party("\u{1b}[2J")), Login::Other(String::new()));
        assert_eq!(read(json!({"loggedIn": true})), Login::Other(String::new()));
        assert_eq!(
            read(json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "bedrock"})),
            Login::Other("claude.ai".to_owned())
        );
        assert_eq!(read(json!({"loggedIn": false})), Login::SignedOut);
        assert!(login(&output(0, "signed in", "")).is_err());
    }

    #[test]
    fn a_good_reply_is_a_plan() {
        let plan = read(&success()).unwrap();
        assert_eq!(plan.note, "n");
        assert_eq!(
            plan.actions,
            [Action::Control {
                element: "e1".into(),
                verb: Verb::Press
            }]
        );
        // Fields this crate does not know are no problem.
        assert!(read(&with(json!({"brand_new_field": [1]}))).is_ok());
    }

    #[test]
    fn plans_must_match_exactly() {
        let press = json!({"type": "control", "element": "e1", "verb": "press"});
        let bad = [
            Value::Null,
            json!("done"),
            json!({"note": "n"}),
            json!({"note": "n", "actions": []}),
            json!({"note": "n", "actions": vec![press.clone(); MAX_ACTIONS_PER_PLAN + 1]}),
            json!({"note": "n", "actions": [press.clone()], "extra": 1}),
            json!({"note": "n", "actions": [{"type": "control", "element": "e1",
                                             "verb": "press", "extra": 1}]}),
            json!({"note": "n", "actions": [{"type": "done", "summary": "s", "extra": 1}]}),
            json!({"note": "n", "actions": [{"type": "shell", "command": "rm"}]}),
            json!({"note": "n", "actions": [{"type": "control", "element": "e1",
                                             "verb": "type"}]}),
            json!({"note": "n", "actions": [{"type": "wait", "ms": MAX_WAIT_MS + 1}]}),
        ];
        for structured in bad {
            let reply = with(json!({ "structured_output": structured }));
            assert!(
                matches!(error(&reply), PlannerError::Invalid(_)),
                "{structured}"
            );
        }
        let most = json!({"note": "n", "actions": vec![press; MAX_ACTIONS_PER_PLAN]});
        assert!(read(&with(json!({ "structured_output": most }))).is_ok());
    }

    #[test]
    fn free_text_is_never_scraped() {
        let text = r#"{"note":"n","actions":[{"type":"done","summary":"s"}]}"#;
        let reply = with(json!({"result": text, "structured_output": null}));
        assert!(matches!(error(&reply), PlannerError::Invalid(_)));
        for stdout in [
            "",
            "Sure! {}",
            text,
            "[]",
            &format!("{}{}", success(), success()),
            &format!("note: {}", success()),
        ] {
            let error = plan(&output(0, stdout, "")).unwrap_err();
            assert!(matches!(error, PlannerError::Invalid(_)), "{stdout}");
        }
        assert!(matches!(
            error(&with(json!({"type": "assistant"}))),
            PlannerError::Invalid(_)
        ));
    }

    #[test]
    fn any_sign_of_tool_use_is_an_error() {
        let changes = [
            json!({"permission_denials": [{"tool_name": "Bash"}]}),
            json!({"permission_denials": null}),
            json!({"usage": {"server_tool_use": {"web_search_requests": 1}}}),
            json!({"usage": {"server_tool_use": {"new_kind": "?"}}}),
            json!({"usage": {}}),
            json!({"modelUsage": {"m": {"webSearchRequests": 2}}}),
            json!({"subagent_stats": {"spawned": 1}}),
        ];
        for change in changes {
            let reply = with(change.clone());
            assert!(matches!(error(&reply), PlannerError::Other(_)), "{change}");
        }
    }

    #[test]
    fn errors_are_classified() {
        let auth = [
            failed(
                json!(401),
                "authentication_error",
                "Failed to authenticate.",
            ),
            failed(json!(403), "permission_error", "no"),
            failed(Value::Null, "", "Not logged in · Please run /login"),
        ];
        for reply in auth {
            assert!(matches!(error(&reply), PlannerError::Auth(_)), "{reply}");
        }
        let limit = [
            failed(json!(429), "rate_limit_error", "slow down"),
            failed(json!(402), "billing_error", "pay"),
            failed(Value::Null, "", "You've hit your limit · resets 3pm"),
            with(json!({"is_error": true, "subtype": "error_max_budget_usd"})),
        ];
        for reply in limit {
            assert!(matches!(error(&reply), PlannerError::Limit(_)), "{reply}");
        }
        let refused = [
            with(json!({"stop_reason": "refusal"})),
            with(json!({"stop_reason": "refusal", "is_error": true})),
        ];
        for reply in refused {
            assert!(matches!(error(&reply), PlannerError::Refused(_)), "{reply}");
        }
        let retries = with(json!({"is_error": true,
                                  "subtype": "error_max_structured_output_retries"}));
        assert!(matches!(error(&retries), PlannerError::Invalid(_)));
        let others = [
            failed(json!(529), "overloaded_error", "busy"),
            failed(json!(404), "not_found_error", "no such model"),
            with(json!({"subtype": "error_during_execution"})),
            with(json!({"is_error": null})),
        ];
        for reply in others {
            assert!(matches!(error(&reply), PlannerError::Other(_)), "{reply}");
        }
    }

    #[test]
    fn errors_do_not_repeat_private_text() {
        let private = "PRIVATE-SCREEN-TEXT";
        let replies = [
            failed(json!(400), "invalid_request_error", private),
            failed(Value::Null, private, private),
            with(json!({"is_error": true, "subtype": private, "result": private})),
            with(json!({"stop_reason": "refusal", "result": private})),
            // Model output exists, so `result` may quote the screen.
            with(json!({"is_error": true, "api_error_status": 429, "result": private})),
            with(json!({"structured_output": {"note": private, "actions": private}})),
            with(json!({"structured_output": {"note": "n",
                        "actions": [{"type": private}]}})),
        ];
        for reply in replies {
            let message = error(&reply).to_string();
            assert!(!message.contains(private), "{message}");
        }
        let long = failed(json!(429), "", &format!("\u{1b}{}\nmore", "a".repeat(999)));
        let PlannerError::Limit(message) = error(&long) else {
            panic!("not a limit");
        };
        assert_eq!(message, "a".repeat(MAX_ERROR_CHARS));
    }

    #[test]
    fn a_failed_process_is_reported() {
        let reply = success().to_string();
        let error = plan(&output(1, &reply, "")).unwrap_err();
        assert!(matches!(error, PlannerError::Other(_)));
        let error = plan(&output(1, "", "error: unknown option '--restricted'\n")).unwrap_err();
        assert!(error.to_string().contains("--restricted"), "{error}");
        let error = plan(&output(1, "", "Not logged in")).unwrap_err();
        assert!(matches!(error, PlannerError::Auth(_)));
        let error = plan(&output(3, "", "PRIVATE trace")).unwrap_err();
        assert!(!error.to_string().contains("PRIVATE"), "{error}");
    }
}
