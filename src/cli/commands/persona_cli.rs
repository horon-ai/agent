//! `horon-agent persona`: manage the personas new sessions start with.
//!
//! Every verb is the shared one in `crate::persona::ops`, so the CLI and the
//! `persona` runtime command refuse the same things with the same words.
//! Project personas are looked up in the current directory.

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;

use crate::persona::ops;

#[derive(Subcommand, Debug)]
pub(crate) enum PersonaCommand {
    /// List personas: the built-in `horon`, then global ones, then this directory's project ones
    List {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Show one persona's fields, or the active one without a selector
    Show {
        /// `horon`, `<id>` or `project:<id>`
        selector: Option<String>,
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Make a built-in or global persona the default for new sessions
    Use {
        /// `horon` or a global persona id
        id: String,
    },
    /// Create a persona file from a commented template
    New {
        /// `<id>` (global store) or `project:<id>` (this directory)
        selector: String,
        /// Copy an existing persona instead of the template
        #[arg(long)]
        from: Option<String>,
    },
    /// Set one field; list keys take comma-separated values and an empty value removes the key
    Set {
        /// `<id>` or `project:<id>`
        selector: String,
        /// Dotted key such as `voice.tone` or `korean.speech_level`
        key: String,
        /// New value; put `--` before a value that looks like an option, such as `-- --help`
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Delete a persona file
    Delete {
        /// `<id>` or `project:<id>`
        selector: String,
    },
    /// Make the built-in `horon` the default persona again
    Reset,
    /// Check that a persona loads and renders within the limits
    Validate {
        /// `horon`, `<id>` or `project:<id>`
        selector: String,
    },
}

pub(crate) fn run(command: &PersonaCommand) -> Result<()> {
    // Only a `project:` selector needs the directory; without one it reports
    // that, and every other verb still works.
    let working_dir = std::env::current_dir();
    let dir = match &working_dir {
        Ok(dir) => Some(dir.as_path()),
        Err(_) => None,
    };
    println!("{}", execute(command, dir)?);
    Ok(())
}

/// Run one verb and return what it prints: the JSON with `--json`, else the text.
fn execute(command: &PersonaCommand, working_dir: Option<&Path>) -> Result<String> {
    let output = |(data, text): (serde_json::Value, String), json: bool| -> Result<String> {
        if json {
            Ok(serde_json::to_string_pretty(&data)?)
        } else {
            Ok(text)
        }
    };
    match command {
        PersonaCommand::List { json } => output(ops::list(None, working_dir), *json),
        PersonaCommand::Show { selector, json } => output(ops::show(selector.as_deref(), None, working_dir)?, *json),
        PersonaCommand::Use { id } => output(ops::use_global(id, working_dir)?, false),
        PersonaCommand::New { selector, from } => output(ops::create(selector, from.as_deref(), working_dir)?, false),
        PersonaCommand::Set { selector, key, value } => output(ops::set(selector, key, value, working_dir)?, false),
        PersonaCommand::Delete { selector } => output(ops::delete(selector, working_dir)?, false),
        PersonaCommand::Reset => output(ops::reset_global()?, false),
        PersonaCommand::Validate { selector } => output(ops::validate(selector, working_dir)?, false),
    }
}

#[cfg(test)]
#[path = "persona_cli_tests.rs"]
mod tests;
