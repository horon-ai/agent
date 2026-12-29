//! Lenient serde deserializers for tool-input fields.
//!
//! Some providers (notably Claude's tool calling) emit numeric and boolean
//! tool arguments as JSON *strings* — e.g. `{"compactions": "0"}` instead of
//! `{"compactions": 0}` — even when the tool's JSON schema declares the field
//! as `integer`/`boolean`. `serde_json` is strict by default and rejects these
//! with errors like `invalid type: string "0", expected u32`, which causes the
//! whole tool call to fail (see issue #106 for `end_ambient_cycle`).
//!
//! These helpers accept either the native JSON type or a string representation
//! and coerce to the target type, so tool inputs survive that provider quirk.
//! Apply them per-field with `#[serde(deserialize_with = ...)]` on fields whose
//! schema declares a numeric or boolean type.

use serde::{Deserialize, Deserializer, de};
use serde_json::Value;
use std::fmt;

struct U32OrString;

impl<'de> de::Visitor<'de> for U32OrString {
    type Value = u32;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a u32 or a string representing a u32")
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<u32, E> {
        u32::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for u32")))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<u32, E> {
        u32::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for u32")))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<u32, E> {
        if v.fract() == 0.0 && v >= 0.0 && v <= f64::from(u32::MAX) {
            Ok(v as u32)
        } else {
            Err(E::custom(format!("number {v} is not a valid u32")))
        }
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<u32, E> {
        let trimmed = v.trim();
        trimmed
            .parse::<u32>()
            .map_err(|_| E::custom(format!("string {trimmed:?} is not a valid u32")))
    }
}

/// Deserialize a `u32` from either a JSON number or a numeric string.
pub fn u32_from_string_or_number<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(U32OrString)
}

struct OptU32OrString;

impl<'de> de::Visitor<'de> for OptU32OrString {
    type Value = Option<u32>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("null, a u32, or a string representing a u32")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(Self)
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        U32OrString.visit_u64(v).map(Some)
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        U32OrString.visit_i64(v).map(Some)
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        U32OrString.visit_f64(v).map(Some)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        if v.trim().is_empty() {
            Ok(None)
        } else {
            U32OrString.visit_str(v).map(Some)
        }
    }
}

/// Deserialize an `Option<u32>` from either a JSON number, a numeric string,
/// or null/missing. Empty strings deserialize to `None`.
pub fn opt_u32_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_option(OptU32OrString)
}

/// Deserialize an optional string where `""` (or only whitespace) means omitted.
///
/// Models often fill an unused optional string argument with `""` instead of
/// leaving it out; reading that as "not given" keeps the call working instead
/// of refusing it for an empty pattern, path or type.
pub fn opt_string_empty_as_none<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<String> = Option::deserialize(deserializer)?;
    Ok(value.filter(|text| !text.trim().is_empty()))
}

struct OneOrManyStrings;

impl<'de> de::Visitor<'de> for OneOrManyStrings {
    type Value = Vec<String>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a path string, an array of path strings, or null")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Vec::new())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Vec::new())
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(Self)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        if v.trim().is_empty() {
            Ok(Vec::new())
        } else {
            Ok(vec![v.to_string()])
        }
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        if v.trim().is_empty() {
            Ok(Vec::new())
        } else {
            Ok(vec![v])
        }
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element::<String>()? {
            if !item.trim().is_empty() {
                out.push(item);
            }
        }
        Ok(out)
    }
}

/// Deserialize a list of strings from one string or an array of them, with
/// `""` entries and `null` read as nothing.
pub fn strings_one_or_many<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_option(OneOrManyStrings)
}

struct OptionalStringArray;

impl<'de> de::Visitor<'de> for OptionalStringArray {
    type Value = Option<Vec<String>>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an array of strings or null")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(Self)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element::<serde_json::Value>()? {
            match item {
                serde_json::Value::String(text) => out.push(text),
                other => {
                    return Err(de::Error::custom(format!(
                        "'args' elements must be strings, got {other}"
                    )));
                }
            }
        }
        Ok(Some(out))
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        if map.next_entry::<de::IgnoredAny, de::IgnoredAny>()?.is_none() {
            Ok(None)
        } else {
            Err(de::Error::custom("'args' must be an array of strings, not a map"))
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("'args' must be an array of strings"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("'args' must be an array of strings"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("'args' must be an array of strings"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("'args' must be an array of strings"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("'args' must be an array of strings"))
    }
}

/// Deserialize an optional string array where `null` and `{}` deserialize to
/// `None`, preserving MCP `args` validation errors on non-arrays or non-string
/// elements without materializing an intermediate `serde_json::Value` for valid
/// arrays or empty maps.
pub fn optional_string_array<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_option(OptionalStringArray)
}

struct BoolOrString;

impl<'de> de::Visitor<'de> for BoolOrString {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a bool or a string representing a bool")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
        Ok(v)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
        match v.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => Ok(true),
            "false" | "0" | "no" | "n" | "" => Ok(false),
            other => Err(E::custom(format!("string {other:?} is not a valid bool"))),
        }
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<bool, E> {
        Ok(v != 0)
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<bool, E> {
        Ok(v != 0)
    }
}

/// Deserialize a `bool` from either a JSON bool or a string/number representation.
pub fn bool_from_string_or_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(BoolOrString)
}
/// A list, the JSON text of one, or its only item.
///
/// For a list the schema a session shows may not name, such as `edits`: the
/// general repair of arguments cannot know there what it should be.
pub fn opt_list_or_its_text<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: de::DeserializeOwned,
{
    let mut sent = Value::deserialize(deserializer)?;
    if let Value::String(text) = &sent {
        if text.trim().is_empty() {
            return Ok(None);
        }
        if let Ok(parsed) = serde_json::from_str::<Value>(text)
            && (parsed.is_array() || parsed.is_object())
        {
            sent = parsed;
        }
    }
    if sent.is_object() {
        sent = Value::Array(vec![sent]);
    }
    serde_json::from_value(sent).map_err(de::Error::custom)
}
