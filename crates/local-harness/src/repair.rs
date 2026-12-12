//! Cleaning up what small local models produce: malformed tool-call JSON, tool calls written
//! as text, and `<think>` blocks.

use regex::Regex;
use serde_json::Value;

use crate::wire::RawCall;

/// Parses tool arguments, fixing the usual damage: markdown fences, text around the object,
/// trailing commas, double-encoded JSON, empty input.
pub fn repair_json(raw: &str) -> Result<Value, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let parsed = serde_json::from_str::<Value>(t).or_else(|first| {
        let mut s = t;
        if let Some(rest) = s.strip_prefix("```") {
            s = rest.split_once('\n').map_or(rest, |(_, body)| body);
            s = s.trim_end().strip_suffix("```").unwrap_or(s);
        }
        if let (Some(a), Some(b)) = (s.find('{'), s.rfind('}')) {
            if a < b {
                s = &s[a..=b];
            }
        }
        let trailing_comma = Regex::new(r",\s*([}\]])").expect("static regex");
        let fixed = trailing_comma.replace_all(s, "$1");
        serde_json::from_str::<Value>(&fixed).map_err(|_| first)
    });
    match parsed {
        Ok(Value::String(inner)) => serde_json::from_str(&inner).map_err(|e| e.to_string()),
        Ok(v) => Ok(v),
        Err(e) => Err(e.to_string()),
    }
}

/// Splits `<think>…</think>` blocks from the visible answer. An unterminated block (the model
/// ran out of tokens while thinking) counts as thinking.
pub fn split_think(text: &str) -> (String, Vec<String>) {
    let mut visible = String::new();
    let mut thoughts = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        visible.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        match after.find("</think>") {
            Some(end) => {
                thoughts.push(after[..end].trim().to_string());
                rest = &after[end + "</think>".len()..];
            }
            None => {
                thoughts.push(after.trim().to_string());
                rest = "";
            }
        }
    }
    visible.push_str(rest);
    (visible.trim().to_string(), thoughts)
}

/// Some servers hand tool calls back as text: `<tool_call>{"name":..,"arguments":{..}}</tool_call>`
/// (Hermes/Qwen templates). Returns the text without those blocks and the calls found.
pub fn extract_embedded_calls(text: &str) -> (String, Vec<RawCall>) {
    let mut cleaned = String::new();
    let mut calls = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<tool_call>") {
        cleaned.push_str(&rest[..start]);
        let after = &rest[start + "<tool_call>".len()..];
        let (inner, next) = match after.find("</tool_call>") {
            Some(end) => (&after[..end], &after[end + "</tool_call>".len()..]),
            None => (after, ""),
        };
        if let Ok(v) = repair_json(inner) {
            if let Some(name) = v["name"].as_str() {
                let args = match &v["arguments"] {
                    Value::String(s) => s.clone(),
                    Value::Null => "{}".to_string(),
                    other => other.to_string(),
                };
                calls.push(RawCall {
                    id: format!("embedded_{}", calls.len()),
                    name: name.to_string(),
                    arguments: args,
                });
            }
        }
        rest = next;
    }
    cleaned.push_str(rest);
    (cleaned.trim().to_string(), calls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repairs_common_malformations() {
        assert_eq!(repair_json("").unwrap(), json!({}));
        assert_eq!(repair_json(r#"{"a":1}"#).unwrap(), json!({"a":1}));
        assert_eq!(
            repair_json("```json\n{\"a\": 1,}\n```").unwrap(),
            json!({"a":1})
        );
        assert_eq!(
            repair_json("Sure! {\"a\":[1,2,],\"b\":\"x\"} done").unwrap(),
            json!({"a":[1,2],"b":"x"})
        );
        assert_eq!(repair_json(r#""{\"a\":2}""#).unwrap(), json!({"a":2}));
        assert!(repair_json("{\"a\": ").is_err());
    }

    #[test]
    fn think_blocks_are_separated_and_unterminated_ones_do_not_leak() {
        let (v, t) = split_think("<think>plan A</think>Answer<think>more");
        assert_eq!(v, "Answer");
        assert_eq!(t, ["plan A", "more"]);
        assert_eq!(split_think("plain"), ("plain".to_string(), vec![]));
    }

    #[test]
    fn embedded_tool_calls_are_lifted_out_of_text() {
        let text = "I will read it.\n<tool_call>\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a.rs\"}}\n</tool_call>";
        let (clean, calls) = extract_embedded_calls(text);
        assert_eq!(clean, "I will read it.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert!(extract_embedded_calls("no calls").1.is_empty());
    }
}
