//! Naming the argument behind a tool's parse error.
//!
//! Serde says "invalid type: sequence, expected a boolean" and stops there. A
//! model that sent ten arguments then has to guess which one to correct.

use serde_json::Value;

/// Most names one message lists.
const NAMES: usize = 3;

/// What is worth remembering of a call's arguments before the tool takes them.
#[derive(Default)]
pub(super) struct Arguments {
    /// Paths the tool's schema refuses.
    refused: Vec<String>,
    /// Every number with its path: a schema's `integer` also admits what a
    /// Rust integer type cannot hold.
    numbers: Vec<(String, f64)>,
}

impl Arguments {
    pub(super) fn of(input: &Value, refused: Vec<String>) -> Self {
        let mut numbers = Vec::new();
        collect_numbers(input, "", &mut numbers);
        Self { refused, numbers }
    }

    /// `error` with the arguments it can only be about, when it is a parse error.
    pub(super) fn name_in(&self, error: anyhow::Error) -> anyhow::Error {
        if !error
            .downcast_ref::<serde_json::Error>()
            .is_some_and(serde_json::Error::is_data)
        {
            return error;
        }
        let message = error.to_string();
        let refused = refused_number(&message);
        let mut names: Vec<&str> = self
            .numbers
            .iter()
            .filter(|(_, number)| refused.is_some_and(|refused| refused.parse() == Ok(*number)))
            .map(|(path, _)| path.as_str())
            .collect();
        if names.is_empty() {
            names = self.refused.iter().map(String::as_str).collect();
        }
        names.dedup();
        names.truncate(NAMES);
        match names.as_slice() {
            [] => error,
            [name] => anyhow::anyhow!("{message} (argument `{name}`)"),
            names => anyhow::anyhow!("{message} (one of the arguments `{}`)", names.join("`, `")),
        }
    }
}

/// The number a serde message quotes: "integer `-1`", "floating point `0.5`".
fn refused_number(message: &str) -> Option<&str> {
    let (_, rest) = message
        .split_once("integer `")
        .or_else(|| message.split_once("floating point `"))?;
    rest.split_once('`').map(|(number, _)| number)
}

fn collect_numbers(value: &Value, path: &str, numbers: &mut Vec<(String, f64)>) {
    match value {
        Value::Number(number) => numbers.extend(number.as_f64().map(|number| (path.to_owned(), number))),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_numbers(item, &format!("{path}[{index}]"), numbers);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                let path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_numbers(item, &path, numbers);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug, serde::Deserialize)]
    #[expect(dead_code, reason = "only parsed")]
    struct Input {
        limit: Option<u8>,
        wake: Option<bool>,
    }

    fn named(input: Value, refused: &[&str]) -> String {
        let arguments = Arguments::of(&input, refused.iter().map(|name| (*name).to_owned()).collect());
        let error = serde_json::from_value::<Input>(input).expect_err("must not parse");
        arguments.name_in(error.into()).to_string()
    }

    #[test]
    fn a_parse_error_names_the_argument() {
        let wake = named(json!({"wake": [], "limit": 3}), &["wake"]);
        assert_eq!(wake, "invalid type: sequence, expected a boolean (argument `wake`)");
        // The schema says `integer`, so only the number itself points at it.
        let limit = named(json!({"limit": -1, "wake": true}), &[]);
        assert!(limit.ends_with("(argument `limit`)"), "{limit}");

        let other = Arguments::of(&json!({"limit": 1}), vec!["limit".to_owned()]);
        assert_eq!(
            other.name_in(anyhow::anyhow!("no such file")).to_string(),
            "no such file"
        );
    }
}
