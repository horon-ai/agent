//! The persona file format: one TOML file per persona.
//!
//! Every struct refuses unknown keys, so a key that does not exist (a `tools`
//! or `permissions` table, a typo) is a load error that names it instead of a
//! setting that is silently ignored. `[extensions]` is the one open table: it
//! is kept for other tools and never reaches the prompt.

use serde::{Deserialize, Serialize};

/// One persona as stored on disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonaFile {
    /// The name the agent uses for itself. Required.
    pub name: String,
    /// One line shown by `list` and `show`; never rendered into the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Reply language used when the language setting is `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Notes for the person editing the file; never rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Phrases the agent should not use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub banned_phrases: Vec<String>,
    #[serde(default)]
    pub identity: Identity,
    #[serde(default)]
    pub personality: Personality,
    #[serde(default)]
    pub voice: Voice,
    #[serde(default)]
    pub address: Address,
    #[serde(default)]
    pub korean: Korean,
    #[serde(default)]
    pub examples: Examples,
    #[serde(default)]
    pub boundaries: Boundaries,
    /// Kept for other tools; never rendered.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub extensions: toml::Table,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Identity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Personality {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Voice {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tone: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub avoid_tone: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formality: Option<Formality>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub humor: Option<Humor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<Verbosity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<Emoji>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclamation: Option<Exclamation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Address {
    /// How to address the user (호칭), for example `민열님`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_title: Option<String>,
    /// How the agent refers to itself (자칭), for example `저`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_reference: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Korean {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speech_level: Option<SpeechLevel>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Examples {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub greeting: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Boundaries {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Formality {
    Formal,
    Neutral,
    Casual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Humor {
    None,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verbosity {
    Concise,
    Balanced,
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Emoji {
    Never,
    Sparing,
    Allowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exclamation {
    Avoid,
    Allowed,
}

/// Korean speech level the agent writes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechLevel {
    /// 하십시오체
    Hapsyo,
    /// 해요체
    Haeyo,
    /// 해체 (반말)
    Hae,
}

impl SpeechLevel {
    /// The Korean name of the level.
    pub const fn korean_name(self) -> &'static str {
        match self {
            Self::Hapsyo => "하십시오체",
            Self::Haeyo => "해요체",
            Self::Hae => "해체",
        }
    }
}

impl Formality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Formal => "formal",
            Self::Neutral => "neutral",
            Self::Casual => "casual",
        }
    }
}

impl Humor {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Light => "light",
        }
    }
}

impl Verbosity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Concise => "concise",
            Self::Balanced => "balanced",
            Self::Detailed => "detailed",
        }
    }
}

impl Emoji {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Sparing => "sparing",
            Self::Allowed => "allowed",
        }
    }
}

impl Exclamation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Avoid => "avoid",
            Self::Allowed => "allowed",
        }
    }
}
