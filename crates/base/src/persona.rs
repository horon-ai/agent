//! Agent personas: the name and voice a user gives horon.
//!
//! A persona is a style layer. It renders as a quoted `# Persona` section after
//! the base prompt and renames the agent in the built-in identity line. It has
//! no key that reaches tools, permissions, approvals, models or safety, and the
//! fixed guard paragraph says so to the model as well.
//!
//! The built-in `horon` persona renders nothing, so a user who never selects a
//! persona gets the same prompt bytes as before personas existed and no persona
//! file is read.

use std::path::Path;

use crate::config::Language;

pub mod ops;
pub mod render;
pub mod schema;
pub mod store;
pub mod validate;

pub use schema::PersonaFile;
pub use store::{BUILTIN_ID, Scope, Selector};
pub use validate::SelectorError;

/// How much of a persona a session's prompt carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderMode {
    /// Name substitution and the `# Persona` section.
    #[default]
    Full,
    /// Name substitution only: task and swarm workers report to their parent,
    /// not to the user, so the voice section would only cost tokens.
    NameOnly,
}

/// A persona ready to apply to a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPersona {
    /// The selector that resolved, as text (`horon`, `mira`, `project:mira`).
    pub selector: String,
    pub scope: Scope,
    pub name: String,
    /// The rendered `# Persona` section; `None` for the built-in persona.
    pub section: Option<String>,
    /// The persona's reply language, if it sets one.
    pub language: Option<Language>,
    /// Why the requested persona was not used, when it fell back to `horon`.
    pub warning: Option<String>,
}

impl ResolvedPersona {
    /// The built-in persona.
    pub fn builtin() -> Self {
        Self {
            selector: BUILTIN_ID.to_string(),
            scope: Scope::BuiltIn,
            name: "Horon".to_string(),
            section: None,
            language: None,
            warning: None,
        }
    }

    pub fn is_builtin(&self) -> bool {
        self.scope == Scope::BuiltIn
    }

    fn fallback(warning: String) -> Self {
        Self {
            warning: Some(warning),
            ..Self::builtin()
        }
    }

    /// The base prompt with this persona's name, or `None` when the name stays
    /// as it is (the built-in persona, or a user-replaced base prompt).
    pub fn substituted_base(&self, base: &str) -> Option<String> {
        if self.is_builtin() {
            return None;
        }
        render::substitute_name(base, &self.name)
    }
}

/// The selector `[persona] active` (or `HORON_AGENT_PERSONA`) names, if any.
pub fn configured_selector() -> Option<String> {
    crate::config::config()
        .persona
        .active
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Resolve the persona a session uses.
///
/// `session_selector` is a session's own choice (it may name a project
/// persona). Without one, the configured selector applies, and a `project:`
/// value there is ignored: a repository never chooses its own persona. Any
/// failure resolves to the built-in persona with a warning.
pub fn resolve(session_selector: Option<&str>, working_dir: Option<&Path>) -> ResolvedPersona {
    let (raw, from_session) = match session_selector {
        Some(raw) => (Some(raw.to_string()), true),
        None => (configured_selector(), false),
    };
    let Some(raw) = raw else {
        return ResolvedPersona::builtin();
    };
    let selector = match Selector::parse(&raw) {
        Ok(selector) => selector,
        Err(error) => return ResolvedPersona::fallback(format!("{error}; using the built-in `{BUILTIN_ID}`")),
    };
    if selector.is_builtin() {
        return ResolvedPersona::builtin();
    }
    if selector.is_project() && !from_session {
        return ResolvedPersona::fallback(format!(
            "`{selector}` is a project persona and can only be selected for a session; using the built-in `{BUILTIN_ID}`"
        ));
    }
    match store::load(&selector, working_dir) {
        Ok(persona) => from_file(&selector, &persona),
        Err(error) => ResolvedPersona::fallback(format!(
            "persona `{selector}` could not be used ({error:#}); using the built-in `{BUILTIN_ID}`"
        )),
    }
}

fn from_file(selector: &Selector, persona: &PersonaFile) -> ResolvedPersona {
    ResolvedPersona {
        selector: selector.to_string(),
        scope: selector.scope(),
        name: persona.name.clone(),
        section: Some(render::render_section(persona)),
        language: reply_language(persona),
        warning: None,
    }
}

/// The persona's reply language. `validate::issues` already refused any value
/// that does not parse, so `None` here only means the persona sets none.
fn reply_language(persona: &PersonaFile) -> Option<Language> {
    let Ok(language) = Language::parse_strict(persona.language.as_deref()?) else {
        return None;
    };
    Some(language)
}

#[cfg(test)]
mod tests;
