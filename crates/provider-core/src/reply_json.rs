//! The JSON in a model's reply. Many models put it in a code fence or behind a
//! sentence, whatever the prompt asks for.

use serde_json::Value;

/// The JSON value `reply` consists of, or else the one inside it.
pub fn extract(reply: &str) -> Option<Value> {
    let reply = reply.trim();
    let read = |text: &str| serde_json::from_str::<Value>(text.trim());
    if let Ok(value) = read(reply) {
        return Some(value);
    }
    for open in ["```json", "```"] {
        let Some((_, rest)) = reply.split_once(open) else {
            continue;
        };
        // A plain fence can name another language on its line.
        let rest = match rest.split_once('\n') {
            Some((_, tail)) if open == "```" => tail,
            _ => rest,
        };
        if let Some((body, _)) = rest.split_once("```")
            && let Ok(value) = read(body)
        {
            return Some(value);
        }
    }
    for (open, close) in [('{', '}'), ('[', ']')] {
        if let (Some(from), Some(to)) = (reply.find(open), reply.rfind(close))
            && from < to
            && let Ok(value) = read(&reply[from..=to])
        {
            return Some(value);
        }
    }
    None
}
