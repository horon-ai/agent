//! Lenient serde helper for string-valued configuration enums.
//!
//! A single unrecognized enum value used to abort parsing of the *entire*
//! `config.toml`, so `Config::load` silently fell back to `Config::default()`
//! and every unrelated setting looked like it was ignored (issue #689).
//! Degrading the one field that is actually wrong is far better than discarding
//! the user's configuration.

use serde::Deserialize;

/// `Option` variant of a lenient enum parse: an unrecognized value becomes
/// `None` ("not configured") rather than a config-wide parse failure.
pub(crate) fn lenient_optional_enum<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let Some(raw) = Option::<String>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let value = serde::de::value::StrDeserializer::<serde::de::value::Error>::new(raw.as_str());
    Ok(T::deserialize(value).ok())
}

/// Defaulting variant of a lenient string-valued parse: an unrecognized value
/// falls back to `T::default()` instead of aborting the whole `config.toml`.
pub(crate) fn lenient_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(lenient_optional_enum(deserializer)?.unwrap_or_else(T::default))
}
