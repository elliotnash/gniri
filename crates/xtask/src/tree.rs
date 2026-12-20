// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding nodes in a widget or actor tree.
//!
//! Both gniri's dump (`gniri msg debug dump-tree`) and the GNOME reference
//! dumps are JSON trees of nodes with `type`, `name`, `classes`, `box` and
//! `children`. One selector syntax addresses both:
//!
//! ```text
//! selector := step (" " step)*          each step searches below the last
//! step     := [Type] ["#" name] ("." class)* ["=" text] [":" index]
//! ```
//!
//! A step matches depth first; `:index` picks the n-th match (default 0).
//! `#panelActivities .workspace-dot:1` is the second dot in the activities
//! button, `.popup-menu-item="New Window"` the item with that label. A name
//! or a text can be in double quotes, and has to be if it has spaces or
//! marks in it.

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

#[derive(Default)]
struct Step<'a> {
    type_name: Option<&'a str>,
    name: Option<&'a str>,
    classes: Vec<&'a str>,
    text: Option<&'a str>,
    index: usize,
}

/// Splits `text` in front of the next of `marks` that is not in quotes.
fn split_at_mark<'a>(text: &'a str, marks: &[char]) -> (&'a str, &'a str) {
    let mut quoted = false;
    let end = text.find(|character| {
        quoted ^= character == '"';
        !quoted && marks.contains(&character)
    });
    text.split_at(end.unwrap_or(text.len()))
}

fn parse_step(step: &str) -> Result<Step<'_>> {
    const MARKS: [char; 4] = ['#', '.', '=', ':'];
    let (type_name, mut rest) = split_at_mark(step, &MARKS);
    let mut parsed = Step {
        type_name: Some(type_name).filter(|name| !name.is_empty()),
        ..Step::default()
    };
    while let Some(mark) = rest.chars().next() {
        let (word, after) = split_at_mark(&rest[1..], &MARKS);
        let word = word.trim_matches('"');
        if word.is_empty() {
            bail!("nothing after {mark:?} in selector step {step:?}");
        }
        match mark {
            '#' => parsed.name = Some(word),
            '.' => parsed.classes.push(word),
            '=' => parsed.text = Some(word),
            _ => {
                parsed.index = word
                    .parse()
                    .map_err(|_| anyhow!("bad index in selector step {step:?}"))?;
            }
        }
        rest = after;
    }
    Ok(parsed)
}

/// A node's classes. gniri dumps a list, the GNOME dump one string.
pub fn classes(node: &Value) -> Vec<&str> {
    match &node["classes"] {
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        Value::String(text) => text.split_whitespace().collect(),
        _ => Vec::new(),
    }
}

pub fn children(node: &Value) -> &[Value] {
    node["children"].as_array().map_or(&[], Vec::as_slice)
}

fn matches(node: &Value, step: &Step) -> bool {
    step.type_name
        .is_none_or(|type_name| node["type"] == type_name)
        && step.name.is_none_or(|name| node["name"] == name)
        && {
            let have = classes(node);
            step.classes.iter().all(|class| have.contains(class))
        }
        && step
            .text
            .is_none_or(|text| texts(node).iter().any(|label| label == text))
}

fn collect<'a>(node: &'a Value, step: &Step, include_self: bool, found: &mut Vec<&'a Value>) {
    if include_self && matches(node, step) {
        found.push(node);
    }
    for child in children(node) {
        collect(child, step, true, found);
    }
}

/// The node `selector` picks below (or at) `root`.
pub fn select<'a>(root: &'a Value, selector: &str) -> Result<&'a Value> {
    let mut current = root;
    let mut rest = selector.trim_start();
    let mut at_root = true;
    while !rest.is_empty() {
        let (text, after) = split_at_mark(rest, &[' ']);
        let step = parse_step(text)?;
        let mut found = Vec::new();
        collect(current, &step, at_root, &mut found);
        current = found.get(step.index).copied().ok_or_else(|| {
            anyhow!(
                "selector {selector:?}: step {text:?} matched {} node(s)",
                found.len()
            )
        })?;
        at_root = false;
        rest = after.trim_start();
    }
    Ok(current)
}

/// `[x, y, width, height]` stored under `key`.
pub fn rect(node: &Value, key: &str) -> Result<[f64; 4]> {
    let numbers: Option<Vec<f64>> = node[key]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_f64).collect());
    match numbers.as_deref() {
        Some(&[x, y, width, height]) => Ok([x, y, width, height]),
        _ => bail!("node has no rectangle {key:?}: {}", node[key]),
    }
}

/// Every node in the tree, depth first.
pub fn walk<'a>(node: &'a Value, visit: &mut dyn FnMut(&'a Value)) {
    visit(node);
    for child in children(node) {
        walk(child, visit);
    }
}

/// The nodes of the tree that have `class`, depth first.
pub fn with_class<'a>(root: &'a Value, class: &str) -> Vec<&'a Value> {
    let mut found = Vec::new();
    walk(root, &mut |node| {
        if classes(node).contains(&class) {
            found.push(node);
        }
    });
    found
}

/// The text of every label in the tree, in order.
pub fn texts(root: &Value) -> Vec<String> {
    let mut texts = Vec::new();
    walk(root, &mut |node| {
        if let Some(text) = node["text"].as_str().filter(|text| !text.is_empty()) {
            texts.push(text.to_owned());
        }
    });
    texts
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample() -> Value {
        json!({
            "type": "GtkCenterBox", "name": "panel", "classes": ["gniri-panel"],
            "box": [0, 0, 1280, 32],
            "children": [
                {"type": "GtkButton", "name": "panelActivities", "classes": ["panel-button"],
                 "children": [
                    {"type": "GtkBox", "name": "", "classes": ["workspace-dot"], "box": [16, 13, 6, 6]},
                    {"type": "GtkBox", "name": "", "classes": ["workspace-dot"], "box": [28, 12, 29, 8]},
                 ]},
                {"type": "StLabel", "name": "", "classes": "clock first-child", "box": [1, 2, 3, 4]},
            ]
        })
    }

    #[test]
    fn selects_by_name_class_type_and_index() {
        let tree = sample();
        assert_eq!(select(&tree, "#panel").unwrap()["type"], "GtkCenterBox");
        assert_eq!(
            rect(
                select(&tree, "#panelActivities .workspace-dot:1").unwrap(),
                "box"
            )
            .unwrap(),
            [28.0, 12.0, 29.0, 8.0]
        );
        assert_eq!(
            rect(select(&tree, "GtkBox.workspace-dot").unwrap(), "box").unwrap(),
            [16.0, 13.0, 6.0, 6.0]
        );
        // Classes given as one string, as in the GNOME dumps.
        assert_eq!(select(&tree, "StLabel.clock").unwrap()["type"], "StLabel");
        assert_eq!(
            select(&tree, ".first-child.clock").unwrap()["type"],
            "StLabel"
        );
    }

    #[test]
    fn a_later_step_never_matches_the_node_it_searches_below() {
        let tree = sample();
        assert!(select(&tree, "#panel #panel").is_err());
    }

    #[test]
    fn selects_by_text_and_by_a_name_with_spaces() {
        let tree = json!({"type": "GtkBox", "children": [
            {"type": "GtkButton", "name": "Zen Browser", "classes": ["item"], "children": [
                {"type": "GtkLabel", "text": "New Window"},
                {"type": "GtkLabel", "text": "Ctrl+N"},
            ]},
            {"type": "GtkButton", "name": "v1.2", "classes": ["item"], "children": [
                {"type": "GtkLabel", "text": "New"},
            ]},
        ]});
        let name = |selector: &str| select(&tree, selector).unwrap()["name"].clone();
        assert_eq!(name(".item=\"New Window\""), "Zen Browser");
        assert_eq!(name(".item=New"), "v1.2");
        assert_eq!(name("#\"Zen Browser\".item"), "Zen Browser");
        assert_eq!(name("#\"v1.2\""), "v1.2");
        assert!(select(&tree, ".item=Window").is_err());
        assert_eq!(
            select(&tree, "#\"Zen Browser\" GtkLabel:1").unwrap()["text"],
            "Ctrl+N"
        );
    }

    #[test]
    fn reports_what_went_wrong() {
        let tree = sample();
        let error = select(&tree, "#panelActivities .workspace-dot:2").unwrap_err();
        assert!(error.to_string().contains("matched 2 node(s)"), "{error}");
        assert!(select(&tree, ".workspace-dot:x").is_err());
        assert!(select(&tree, "GtkBox.").is_err());
        assert!(rect(select(&tree, "#panelActivities").unwrap(), "box").is_err());
    }
}
