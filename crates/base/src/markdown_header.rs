//! The YAML header of a Markdown file that people write by hand.

use anyhow::Result;
use serde::de::DeserializeOwned;
use serde_yaml::Value;

/// Read a header into `T`.
///
/// `description: Use when: it rains` is not YAML, and it is the usual way to
/// write one: such a value is read as the text it is, as other tools do.
pub(crate) fn read<T: DeserializeOwned>(yaml: &str) -> Result<T> {
    let error = match serde_yaml::from_str(yaml) {
        Ok(header) => return Ok(header),
        Err(error) => error,
    };
    if serde_yaml::from_str::<Value>(yaml).is_err()
        && let Ok(header) = serde_yaml::from_str(&with_text_quoted(yaml))
    {
        return Ok(header);
    }
    Err(error.into())
}

/// `yaml` with every top-level value or sequence item that cannot parse as YAML
/// put in quotes.
fn with_text_quoted(yaml: &str) -> String {
    let mut out = String::with_capacity(yaml.len() + 16);
    let mut lines = yaml.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some((prefix, item)) = sequence_item(line)
            && !item.is_empty()
            && serde_yaml::from_str::<Value>(item).is_err()
        {
            out.push_str(prefix);
            out.push_str(&quoted(item));
            out.push('\n');
            continue;
        }
        // A block text or a list goes on in the lines below.
        let goes_on = lines.peek().is_some_and(|next| next.starts_with([' ', '\t']));
        let pair = line
            .split_once(':')
            .filter(|_| !line.starts_with([' ', '\t', '#', '-']))
            .map(|(key, value)| (key, value.trim()));
        match pair {
            Some((key, value)) if !goes_on && !stands_alone(value) => {
                out.push_str(key);
                out.push_str(": ");
                out.push_str(&quoted(value));
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

/// Split an indented YAML sequence line (`  - **/*.{ts,tsx}`) into its prefix
/// (`"  - "`) and trimmed item value (`"**/*.{ts,tsx}"`).
fn sequence_item(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let rest = trimmed.strip_prefix("- ")?;
    let prefix_len = line.len() - rest.len();
    Some((&line[..prefix_len], rest.trim()))
}

/// Whether `value` is YAML by itself and not a mapping that a colon made of it.
fn stands_alone(value: &str) -> bool {
    match serde_yaml::from_str::<Value>(value) {
        Ok(Value::Mapping(_)) => value.starts_with('{'),
        Ok(_) => true,
        Err(_) => false,
    }
}

/// A YAML string in double quotes.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Header {
        name: String,
        description: String,
        tools: Option<Vec<String>>,
    }

    #[test]
    fn a_colon_in_a_description_is_text() {
        let header: Header =
            read("name: rain\ndescription: Use when: it \"rains\" \\o/\ntools:\n  - bash\n  - read\n").unwrap();
        assert_eq!(header.name, "rain");
        assert_eq!(header.description, "Use when: it \"rains\" \\o/");
        assert_eq!(header.tools.unwrap(), ["bash", "read"]);
        for value in [
            "`horon` first",
            "@name of a person",
            "100% cotton: yes",
            "사용: 비가 올 때",
            "[file] [mode]",
        ] {
            let header: Header = read(&format!("name: x\ndescription: {value}")).unwrap();
            assert_eq!(header.description, value);
        }
    }

    #[test]
    fn what_is_missing_or_of_the_wrong_kind_is_still_an_error() {
        assert!(read::<Header>("name: x").is_err());
        assert!(read::<Header>("name: x\ndescription: [a, b]").is_err());
    }
}
