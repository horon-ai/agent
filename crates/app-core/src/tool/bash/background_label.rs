//! The short name a background command has in lists.

use super::truncate_str;

/// The description of a command, or what its first words say it runs.
pub(super) fn summarize_background_command(description: Option<&str>, command: &str) -> String {
    if let Some(description) = description.map(str::trim).filter(|description| !description.is_empty()) {
        return truncate_str(description, 28).to_string();
    }

    let trimmed = command.trim();
    if trimmed.is_empty() {
        return "bash".to_string();
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let start = tokens.iter().position(|token| !token.contains('=')).unwrap_or(0);
    let tokens = &tokens[start..];
    if tokens.is_empty() {
        return truncate_str(trimmed, 28).to_string();
    }

    let label = match tokens {
        ["python" | "python3" | "bash" | "sh" | "node", script, ..] if !script.starts_with('-') => {
            std::path::Path::new(script)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(script)
                .to_string()
        }
        ["cargo", subcommand, ..] => format!("cargo {}", subcommand),
        ["npm" | "pnpm" | "yarn", command, script, ..] if *command == "run" => {
            format!("{} {} {}", tokens[0], command, script)
        }
        [first, second, ..] => format!("{} {}", first, second),
        [first] => first.to_string(),
        [] => "bash".to_string(),
    };

    truncate_str(&label, 28).to_string()
}
