// SPDX-License-Identifier: GPL-3.0-or-later

//! What goes over the socket between gniri and its plugin for Claude Code:
//! one JSON object a line, both ways.
//!
//! A connection opens with a [`Hello`]:
//!
//! - **The hook** (`gniri claude hook`) runs as Claude Code's
//!   `PermissionRequest` hook while a question, plan or permission prompt
//!   shows, and sends what Claude Code gave it. gniri answers, at most
//!   once, with the line the hook is to print: the hook's decision. Closing
//!   without one leaves the decision to the terminal, which asks at the
//!   same time; whichever answers first wins.
//! - **The bridge** (`gniri claude bridge`) runs in each session for as
//!   long as it does, started by the plugin's mod. It sends what the
//!   session reports ([`Report`]) and receives what to do ([`Order`]).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::history::one_line;
use super::{Answer, AskKind, Choice, Limit, Question};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hello {
    /// The hook's input, as Claude Code gave it.
    Ask(Value),
    /// From the session whose process this is.
    Bridge { pid: u32 },
}

/// From a session's bridge, as the mod writes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Report {
    /// A turn ended: what Claude said last, and why it ended (`answer`,
    /// `aborted`, `refusal`, `error`).
    Turn {
        #[serde(default)]
        answer: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    },
    Measure {
        #[serde(default, rename = "rateLimits")]
        rate_limits: Vec<RateLimit>,
    },
}

/// As the mods API reports a limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateLimit {
    pub kind: String,
    #[serde(rename = "percentUsed")]
    pub percent_used: f64,
    #[serde(default, rename = "resetsAt")]
    pub resets_at: Option<String>,
}

/// To a session's bridge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// Send this as the user's prompt once the session is idle.
    Submit(String),
    /// Put this in the prompt box.
    Fill(String),
}

impl RateLimit {
    pub fn limit(&self) -> Limit {
        Limit {
            kind: self.kind.clone(),
            percent: self.percent_used,
            resets: self.resets_at.as_deref().and_then(parse_time),
        }
    }
}

/// An ISO 8601 time with an offset, in seconds since the epoch.
pub fn parse_time(text: &str) -> Option<i64> {
    let (date, time) = text.split_once('T')?;
    let mut date = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, offset) = match time.find(['Z', '+', '-']) {
        Some(at) => time.split_at(at),
        None => (time, "Z"),
    };
    let mut clock = clock.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: f64 = clock.next().unwrap_or("0").parse().ok()?;
    let offset = match offset {
        "Z" | "" => 0,
        sign_and_time => {
            let sign = if sign_and_time.starts_with('-') {
                -1
            } else {
                1
            };
            let mut parts = sign_and_time[1..].split(':');
            let hours: i64 = parts.next()?.parse().ok()?;
            let minutes: i64 = parts.next().unwrap_or("0").parse().ok()?;
            sign * (hours * 3600 + minutes * 60)
        }
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + minute * 60 + second as i64 - offset)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// What the hook's input asks of the user.
pub fn ask_kind(input: &Value, claude_dir: Option<&Path>) -> AskKind {
    let tool = input.get("tool_name").and_then(Value::as_str).unwrap_or("");
    let tool_input = input.get("tool_input").cloned().unwrap_or(Value::Null);
    match tool {
        "AskUserQuestion" => AskKind::Questions(questions(&tool_input)),
        "ExitPlanMode" => {
            let session = input.get("session_id").and_then(Value::as_str);
            let plan = tool_input
                .get("plan")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    claude_dir
                        .zip(session)
                        .and_then(|(dir, id)| plan_file(dir, id))
                });
            AskKind::Plan(plan)
        }
        _ => AskKind::Permission {
            tool: tool.to_owned(),
            summary: summary(&tool_input),
        },
    }
}

fn questions(tool_input: &Value) -> Vec<Question> {
    let text = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    tool_input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|question| Question {
            question: text(question, "question"),
            header: text(question, "header"),
            multiple: question
                .get("multiSelect")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            options: question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|option| Choice {
                    label: text(option, "label"),
                    description: text(option, "description"),
                })
                .collect(),
        })
        .collect()
}

/// The plan Claude Code wrote for the session: `plans/<words>-of-<id>.md`,
/// the newest if there are several.
fn plan_file(claude_dir: &Path, session: &str) -> Option<String> {
    let suffix = format!("-of-{session}.md");
    let newest = std::fs::read_dir(claude_dir.join("plans"))
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(&suffix))
        .max_by_key(|entry| entry.metadata().and_then(|m| m.modified()).ok())?;
    std::fs::read_to_string(newest.path()).ok()
}

/// What a tool call is about, on one line: a command, a file, an address.
fn summary(tool_input: &Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "url",
        "pattern",
        "query",
        "prompt",
    ] {
        if let Some(text) = tool_input.get(key).and_then(Value::as_str) {
            return one_line(text, 160);
        }
    }
    match tool_input {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        other => one_line(&other.to_string(), 160),
    }
}

/// The line the hook prints for `answer`: Claude Code's `PermissionRequest`
/// decision. Questions and plans need the call's input back, with the
/// answers added for questions.
pub fn decision(input: &Value, kind: &AskKind, answer: &Answer) -> Value {
    let mut tool_input = match input.get("tool_input") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let decision = match answer {
        Answer::Questions(answers) => {
            let questions = match kind {
                AskKind::Questions(questions) => questions.as_slice(),
                _ => &[],
            };
            let answers: Map<String, Value> = questions
                .iter()
                .zip(answers)
                .map(|(question, answer)| (question.question.clone(), Value::from(answer.clone())))
                .collect();
            tool_input.insert("answers".to_owned(), Value::Object(answers));
            json!({"behavior": "allow", "updatedInput": tool_input})
        }
        Answer::Allow => json!({"behavior": "allow", "updatedInput": tool_input}),
        Answer::Deny(reason) => match reason.as_deref().map(str::trim) {
            Some(reason) if !reason.is_empty() => json!({"behavior": "deny", "message": reason}),
            _ => json!({"behavior": "deny"}),
        },
    };
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question_input() -> Value {
        json!({
            "session_id": "s",
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [
                {"question": "Which colour?", "header": "Colour", "multiSelect": false,
                 "options": [{"label": "Red", "description": "Warm"}, {"label": "Blue", "description": "Cool"}]},
                {"question": "Which sizes?", "header": "Size", "multiSelect": true,
                 "options": [{"label": "S", "description": ""}, {"label": "L", "description": ""}]}
            ]}
        })
    }

    #[test]
    fn answers_go_back_keyed_by_question_with_the_input() {
        let input = question_input();
        let kind = ask_kind(&input, None);
        let AskKind::Questions(questions) = &kind else {
            panic!("{kind:?}");
        };
        assert_eq!(questions.len(), 2);
        assert!(questions[1].multiple);
        assert_eq!(questions[0].options[1].description, "Cool");

        let output = decision(
            &input,
            &kind,
            &Answer::Questions(vec!["Blue".to_owned(), "S, L".to_owned()]),
        );
        let decision = &output["hookSpecificOutput"]["decision"];
        assert_eq!(decision["behavior"], "allow");
        assert_eq!(decision["updatedInput"]["answers"]["Which colour?"], "Blue");
        assert_eq!(decision["updatedInput"]["answers"]["Which sizes?"], "S, L");
        assert_eq!(decision["updatedInput"]["questions"][0]["header"], "Colour");
        assert_eq!(
            output["hookSpecificOutput"]["hookEventName"],
            "PermissionRequest"
        );
    }

    #[test]
    fn a_plan_is_read_from_its_file_and_a_refusal_carries_the_reason() {
        let dir = std::env::temp_dir().join(format!("gniri-claude-plan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("plans")).unwrap();
        std::fs::write(dir.join("plans/quiet-fox-of-s1.md"), "# The plan").unwrap();
        std::fs::write(dir.join("plans/other-of-s2.md"), "# Not this").unwrap();
        let input = json!({"session_id": "s1", "tool_name": "ExitPlanMode", "tool_input": {}});
        let kind = ask_kind(&input, Some(&dir));
        assert_eq!(kind, AskKind::Plan(Some("# The plan".to_owned())));

        let refused = decision(&input, &kind, &Answer::Deny(Some("Add tests.".to_owned())));
        assert_eq!(
            refused["hookSpecificOutput"]["decision"],
            json!({"behavior": "deny", "message": "Add tests."})
        );
        let allowed = decision(&input, &kind, &Answer::Allow);
        assert_eq!(
            allowed["hookSpecificOutput"]["decision"],
            json!({"behavior": "allow", "updatedInput": {}})
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_permission_prompt_says_what_it_is_about() {
        let input = json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf build\necho done", "description": "Clean"}});
        assert_eq!(
            ask_kind(&input, None),
            AskKind::Permission {
                tool: "Bash".to_owned(),
                summary: "rm -rf build".to_owned()
            }
        );
    }

    #[test]
    fn times_with_offsets() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2026-12-17T10:00:00.5Z"), Some(1_797_501_600));
        assert_eq!(parse_time("2026-12-17T12:00:00+02:00"), Some(1_797_501_600));
        assert_eq!(parse_time("nonsense"), None);
    }

    #[test]
    fn reports_read_as_the_mod_writes_them() {
        let report: Report = serde_json::from_str(
            r#"{"measure":{"rateLimits":[{"kind":"five_hour","percentUsed":23.5,"resetsAt":"1970-01-01T01:00:00Z"}],"context":{}}}"#,
        )
        .unwrap();
        let Report::Measure { rate_limits } = report else {
            panic!();
        };
        assert_eq!(
            rate_limits[0].limit(),
            Limit {
                kind: "five_hour".to_owned(),
                percent: 23.5,
                resets: Some(3600)
            }
        );
        let order = serde_json::to_string(&Order::Submit("yes".to_owned())).unwrap();
        assert_eq!(order, r#"{"submit":"yes"}"#);
    }
}
