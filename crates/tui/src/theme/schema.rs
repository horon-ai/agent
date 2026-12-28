//! The theme file schema and its validation.
//!
//! A theme is one JSON object with a required `name`, a required `colors`
//! table and optional `vars` and `symbols` tables. Validation runs before any
//! colour is used, and every failure names the theme, the group and the token,
//! because a theme with one missing token would otherwise render as a silently
//! uncoloured interface.
//!
//! A colour value is one of:
//!
//! - `"#RRGGBB"`, an exact RGB colour,
//! - an integer `0` to `255`, a 256-colour palette index,
//! - the name of an entry in `vars`,
//! - `""`, the terminal's own default colour.

use std::collections::BTreeMap;

use ratatui::style::Color;
use serde_json::Value;

use super::changes::ChangePalette;
use super::depth::ColorDepth;
use super::symbols::SymbolPreset;

/// The dark theme shipped with the binary.
pub const BUILTIN_DARK: &str = include_str!("../../themes/dark.json");
/// The light theme shipped with the binary.
pub const BUILTIN_LIGHT: &str = include_str!("../../themes/light.json");
/// Dracula, the purple-and-pink dark palette.
pub const BUILTIN_DRACULA: &str = include_str!("../../themes/dracula.json");
/// Catppuccin Mocha, the soft pastel dark palette.
pub const BUILTIN_CATPPUCCIN: &str = include_str!("../../themes/catppuccin.json");
/// Nord, the arctic blue-grey dark palette.
pub const BUILTIN_NORD: &str = include_str!("../../themes/nord.json");
/// Gruvbox Dark, the warm retro palette.
pub const BUILTIN_GRUVBOX: &str = include_str!("../../themes/gruvbox.json");
/// Tokyo Night, the blue-and-purple storm palette.
pub const BUILTIN_TOKYO_NIGHT: &str = include_str!("../../themes/tokyo-night.json");
/// Rosé Pine, the muted rose dark palette.
pub const BUILTIN_ROSE_PINE: &str = include_str!("../../themes/rose-pine.json");
/// Minimal, the monochrome dark palette with a blue accent.
pub const BUILTIN_MINIMAL: &str = include_str!("../../themes/minimal.json");
/// Cyberpunk, the neon cyan-and-magenta dark palette.
pub const BUILTIN_CYBERPUNK: &str = include_str!("../../themes/cyberpunk.json");
/// Ocean, the deep sea blue-green palette.
pub const BUILTIN_OCEAN: &str = include_str!("../../themes/ocean.json");
/// Retro, the amber CRT palette.
pub const BUILTIN_RETRO: &str = include_str!("../../themes/retro.json");
/// Claude Code, the warm terracotta dark palette.
pub const BUILTIN_CLAUDE_CODE: &str = include_str!("../../themes/claude-code.json");
/// Codex, the monochrome dark palette with a green accent.
pub const BUILTIN_CODEX: &str = include_str!("../../themes/codex.json");
/// Gemini CLI, the blue-and-lavender dark palette.
pub const BUILTIN_GEMINI_CLI: &str = include_str!("../../themes/gemini-cli.json");

/// The built-in theme names, in the order the settings pick list offers them.
pub const BUILTIN_NAMES: &[&str] = &[
    "dark",
    "light",
    "dracula",
    "catppuccin",
    "nord",
    "gruvbox",
    "tokyo-night",
    "rose-pine",
    "minimal",
    "cyberpunk",
    "ocean",
    "retro",
    "claude-code",
    "gemini-cli",
    "codex",
];

/// The built-in theme names, in pick-list order.
pub fn builtin_names() -> &'static [&'static str] {
    BUILTIN_NAMES
}

/// The built-in source for `name`, if one has that name.
///
/// Built-ins win over a user file of the same name, so this is the first
/// lookup step.
pub fn builtin_source(name: &str) -> Option<&'static str> {
    match name {
        "dark" => Some(BUILTIN_DARK),
        "light" => Some(BUILTIN_LIGHT),
        "dracula" => Some(BUILTIN_DRACULA),
        "catppuccin" => Some(BUILTIN_CATPPUCCIN),
        "nord" => Some(BUILTIN_NORD),
        "gruvbox" => Some(BUILTIN_GRUVBOX),
        "tokyo-night" => Some(BUILTIN_TOKYO_NIGHT),
        "rose-pine" => Some(BUILTIN_ROSE_PINE),
        "minimal" => Some(BUILTIN_MINIMAL),
        "cyberpunk" => Some(BUILTIN_CYBERPUNK),
        "ocean" => Some(BUILTIN_OCEAN),
        "retro" => Some(BUILTIN_RETRO),
        "claude-code" => Some(BUILTIN_CLAUDE_CODE),
        "codex" => Some(BUILTIN_CODEX),
        "gemini-cli" => Some(BUILTIN_GEMINI_CLI),
        _ => None,
    }
}

/// The `core` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreColors {
    /// Selection and attention colour.
    pub accent: Color,
    /// Lines and frames.
    pub border: Color,
    /// Secondary text.
    pub muted: Color,
    /// Primary text.
    pub text: Color,
    /// A positive outcome.
    pub success: Color,
    /// Something worth noticing.
    pub warning: Color,
    /// A failure.
    pub error: Color,
}

impl Default for CoreColors {
    fn default() -> Self {
        Self {
            accent: Color::Rgb(0x7a, 0xa2, 0xf7),
            border: Color::Rgb(0x3b, 0x42, 0x61),
            muted: Color::Rgb(0x56, 0x5f, 0x89),
            text: Color::Rgb(0xc0, 0xca, 0xf5),
            success: Color::Rgb(0x9e, 0xce, 0x6a),
            warning: Color::Rgb(0xe0, 0xaf, 0x68),
            error: Color::Rgb(0xf7, 0x76, 0x8e),
        }
    }
}

/// The `transcript` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptColors {
    /// A message the user sent.
    pub user_text: Color,
    /// Model output.
    pub assistant_text: Color,
    /// The name of a tool call.
    pub tool_title: Color,
    /// A tool call that is still running.
    pub tool_running: Color,
    /// A tool call that finished without an error.
    pub tool_done: Color,
    /// A tool call that failed.
    pub tool_error: Color,
    /// Session-level information.
    pub notice: Color,
}

impl Default for TranscriptColors {
    fn default() -> Self {
        Self {
            user_text: Color::Rgb(0x7d, 0xcf, 0xff),
            assistant_text: Color::Rgb(0xc0, 0xca, 0xf5),
            tool_title: Color::Rgb(0xbb, 0x9a, 0xf7),
            tool_running: Color::Rgb(0xe0, 0xaf, 0x68),
            tool_done: Color::Rgb(0x9e, 0xce, 0x6a),
            tool_error: Color::Rgb(0xf7, 0x76, 0x8e),
            notice: Color::Rgb(0x56, 0x5f, 0x89),
        }
    }
}

/// The `prompt` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptColors {
    /// The frame of a prompt blocking the turn.
    pub prompt_border: Color,
    /// The prompt's text.
    pub prompt_text: Color,
    /// Background of the selected or headline prompt row.
    pub selected_bg: Color,
}

impl Default for PromptColors {
    fn default() -> Self {
        Self {
            prompt_border: Color::Rgb(0x7a, 0xa2, 0xf7),
            prompt_text: Color::Rgb(0xc0, 0xca, 0xf5),
            selected_bg: Color::Rgb(0x28, 0x34, 0x57),
        }
    }
}

/// The `status` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusColors {
    /// Background of the bottom line.
    pub status_bg: Color,
    /// Foreground of the bottom line.
    pub status_text: Color,
    /// Colour of the attached-to part.
    pub status_accent: Color,
}

impl Default for StatusColors {
    fn default() -> Self {
        Self {
            status_bg: Color::Rgb(0x1f, 0x23, 0x35),
            status_text: Color::Rgb(0xc0, 0xca, 0xf5),
            status_accent: Color::Rgb(0x7a, 0xa2, 0xf7),
        }
    }
}

/// The optional `surface` tokens: panels, cards, code and diffs.
///
/// A theme file may name any of them in its `colors` table; one it leaves out
/// is derived from the required tokens (see [`SurfaceColors::derive`]), so a
/// theme written before these tokens existed still loads and still draws
/// every panel in its own palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceColors {
    /// The face behind a user message, a popup or an overlay.
    pub surface: Color,
    /// A second face, raised above `surface`: a code block.
    pub surface_raised: Color,
    /// The tint behind a tool call still preparing or running.
    pub card_running: Color,
    /// The tint behind a failed or refused tool call.
    pub card_error: Color,
    /// The tint behind a tool call or prompt waiting for an answer.
    pub card_waiting: Color,
    /// Decorative lines only: rails, tree lines, rules.
    pub dim: Color,
    /// Markdown headings.
    pub heading: Color,
    /// Markdown links.
    pub link: Color,
    /// Inline code.
    pub code: Color,
    /// The background of an added diff line.
    pub diff_add_bg: Color,
    /// The background of a removed diff line.
    pub diff_remove_bg: Color,
    /// The background of the changed span inside an added line.
    pub diff_add_emph: Color,
    /// The background of the changed span inside a removed line.
    pub diff_remove_emph: Color,
    /// Keywords in highlighted code.
    pub syntax_keyword: Color,
    /// String literals in highlighted code.
    pub syntax_string: Color,
    /// Number literals in highlighted code.
    pub syntax_number: Color,
    /// Comments in highlighted code.
    pub syntax_comment: Color,
    /// Function names in highlighted code.
    pub syntax_function: Color,
    /// Type names in highlighted code.
    pub syntax_type: Color,
}

/// The `surface` token names, in the order a theme file documents them.
pub const SURFACE_TOKENS: &[&str] = &[
    "surface",
    "surface_raised",
    "card_running",
    "card_error",
    "card_waiting",
    "dim",
    "heading",
    "link",
    "code",
    "diff_add_bg",
    "diff_remove_bg",
    "diff_add_emph",
    "diff_remove_emph",
    "syntax_keyword",
    "syntax_string",
    "syntax_number",
    "syntax_comment",
    "syntax_function",
    "syntax_type",
];

impl SurfaceColors {
    /// The surface tokens a theme that names none of them draws with.
    ///
    /// Faces start from the status line's background, the one surface every
    /// theme already chose to sit behind text, and each tint mixes a little of
    /// the matching state colour into it: enough to tell a running card from a
    /// failed one, not so much that text on it loses contrast.
    pub fn derive(core: &CoreColors, transcript: &TranscriptColors, status: &StatusColors) -> Self {
        let face = status.status_bg;
        Self {
            surface: face,
            surface_raised: mix(face, core.text, 0.04),
            card_running: mix(face, transcript.tool_running, 0.10),
            card_error: mix(face, transcript.tool_error, 0.10),
            card_waiting: mix(face, core.warning, 0.10),
            dim: core.border,
            heading: core.accent,
            link: core.accent,
            code: transcript.tool_title,
            diff_add_bg: mix(face, core.success, 0.12),
            diff_remove_bg: mix(face, core.error, 0.12),
            diff_add_emph: mix(face, core.success, 0.28),
            diff_remove_emph: mix(face, core.error, 0.28),
            syntax_keyword: transcript.tool_title,
            syntax_string: core.success,
            syntax_number: core.warning,
            syntax_comment: core.muted,
            syntax_function: core.accent,
            syntax_type: transcript.user_text,
        }
    }
}

impl Default for SurfaceColors {
    fn default() -> Self {
        Self::derive(
            &CoreColors::default(),
            &TranscriptColors::default(),
            &StatusColors::default(),
        )
    }
}

/// `base` moved `amount` of the way toward `toward`, for two RGB colours.
///
/// A colour that is not RGB (a palette index, the terminal's own) has no
/// channels to mix, so the base is kept: the tint is lost, the text on it is
/// not.
pub(crate) fn mix(base: Color, toward: Color, amount: f32) -> Color {
    match (base, toward) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let channel = |a: u8, b: u8| {
                let value = f32::from(a) + (f32::from(b) - f32::from(a)) * amount;
                value.round().clamp(0.0, 255.0) as u8
            };
            Color::Rgb(channel(r1, r2), channel(g1, g2), channel(b1, b2))
        }
        _ => base,
    }
}

/// A validated theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// The theme's own name, which may differ from the file name.
    pub name: String,
    /// The `core` group.
    pub core: CoreColors,
    /// The `transcript` group.
    pub transcript: TranscriptColors,
    /// The `prompt` group.
    pub prompt: PromptColors,
    /// The `status` group.
    pub status: StatusColors,
    /// The optional `surface` tokens, named in the file or derived.
    pub surface: SurfaceColors,
    /// The colours the terminal shows, which this copy was brought down to.
    ///
    /// Not part of the file: a theme parses as true colour, and
    /// [`super::depth::adapt`] sets it on the copy the renderer reads.
    pub depth: ColorDepth,
    /// The change palette the renderer draws with.
    ///
    /// Not part of the file: a theme always parses as [`ChangePalette::Theme`],
    /// and the setting that turns the accessible pair on replaces this field on
    /// the copy the renderer reads (see [`super::changes`]).
    pub changes: ChangePalette,
    /// The preset this theme asks for, if any.
    pub symbols: Option<SymbolPreset>,
}

impl Default for Theme {
    /// The dark palette, used before the first theme file is resolved.
    fn default() -> Self {
        Self {
            name: "dark".to_string(),
            core: CoreColors::default(),
            transcript: TranscriptColors::default(),
            prompt: PromptColors::default(),
            status: StatusColors::default(),
            surface: SurfaceColors::default(),
            depth: ColorDepth::TrueColor,
            changes: ChangePalette::Theme,
            symbols: Some(SymbolPreset::Unicode),
        }
    }
}

impl Theme {
    /// The style that marks a selected row: its background where the terminal
    /// has backgrounds, reversed text where it does not.
    pub fn selected(&self) -> ratatui::style::Style {
        if self.depth.has_backgrounds() {
            ratatui::style::Style::default().bg(self.prompt.selected_bg)
        } else {
            ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::REVERSED)
        }
    }
}

/// Parse and validate one theme document.
///
/// `origin` names the file the text came from and appears in every error.
pub fn parse(text: &str, origin: &str) -> Result<Theme, String> {
    let root: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|error| format!("{origin}: {error}"))?;
    let object = root
        .as_object()
        .ok_or_else(|| format!("{origin}: the theme must be a JSON object"))?;
    let name = object.get("name").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() {
        return Err(format!("{origin}: missing required string `name`"));
    }
    let error = |message: &str| format!("theme `{name}`: {message}");

    let mut vars: BTreeMap<&str, Color> = BTreeMap::new();
    if let Some(value) = object.get("vars") {
        let table = value.as_object().ok_or_else(|| error("`vars` must be an object"))?;
        for (key, value) in table {
            let color = concrete_color(value).map_err(|problem| error(&format!("vars.{key}: {problem}")))?;
            vars.insert(key.as_str(), color);
        }
    }

    let colors = object
        .get("colors")
        .ok_or_else(|| error("missing the `colors` object"))?
        .as_object()
        .ok_or_else(|| error("`colors` must be an object"))?;
    let mut resolved: BTreeMap<&str, Color> = BTreeMap::new();
    for (token, value) in colors {
        let color = resolve_color(value, &vars).map_err(|problem| error(&format!("colors.{token}: {problem}")))?;
        resolved.insert(token.as_str(), color);
    }

    let token = |group: &str, token: &str| {
        resolved
            .get(token)
            .copied()
            .ok_or_else(|| error(&format!("group `{group}` is missing token `{token}`")))
    };

    let core = CoreColors {
        accent: token("core", "accent")?,
        border: token("core", "border")?,
        muted: token("core", "muted")?,
        text: token("core", "text")?,
        success: token("core", "success")?,
        warning: token("core", "warning")?,
        error: token("core", "error")?,
    };
    let transcript = TranscriptColors {
        user_text: token("transcript", "user_text")?,
        assistant_text: token("transcript", "assistant_text")?,
        tool_title: token("transcript", "tool_title")?,
        tool_running: token("transcript", "tool_running")?,
        tool_done: token("transcript", "tool_done")?,
        tool_error: token("transcript", "tool_error")?,
        notice: token("transcript", "notice")?,
    };
    let prompt = PromptColors {
        prompt_border: token("prompt", "prompt_border")?,
        prompt_text: token("prompt", "prompt_text")?,
        selected_bg: token("prompt", "selected_bg")?,
    };
    let status = StatusColors {
        status_bg: token("status", "status_bg")?,
        status_text: token("status", "status_text")?,
        status_accent: token("status", "status_accent")?,
    };
    // The surface tokens are optional: each one the file names wins, and the
    // rest are derived from the required groups above.
    let derived = SurfaceColors::derive(&core, &transcript, &status);
    let optional = |name: &str, fallback: Color| resolved.get(name).copied().unwrap_or(fallback);
    let surface = SurfaceColors {
        surface: optional("surface", derived.surface),
        surface_raised: optional("surface_raised", derived.surface_raised),
        card_running: optional("card_running", derived.card_running),
        card_error: optional("card_error", derived.card_error),
        card_waiting: optional("card_waiting", derived.card_waiting),
        dim: optional("dim", derived.dim),
        heading: optional("heading", derived.heading),
        link: optional("link", derived.link),
        code: optional("code", derived.code),
        diff_add_bg: optional("diff_add_bg", derived.diff_add_bg),
        diff_remove_bg: optional("diff_remove_bg", derived.diff_remove_bg),
        diff_add_emph: optional("diff_add_emph", derived.diff_add_emph),
        diff_remove_emph: optional("diff_remove_emph", derived.diff_remove_emph),
        syntax_keyword: optional("syntax_keyword", derived.syntax_keyword),
        syntax_string: optional("syntax_string", derived.syntax_string),
        syntax_number: optional("syntax_number", derived.syntax_number),
        syntax_comment: optional("syntax_comment", derived.syntax_comment),
        syntax_function: optional("syntax_function", derived.syntax_function),
        syntax_type: optional("syntax_type", derived.syntax_type),
    };

    let symbols = match object.get("symbols") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let table = value
                .as_object()
                .ok_or_else(|| error("group `symbols` must be an object"))?;
            match table.get("preset") {
                None | Some(Value::Null) => None,
                Some(Value::String(preset)) => Some(
                    SymbolPreset::parse(preset)
                        .ok_or_else(|| error(&format!("group `symbols` has unknown preset `{preset}`")))?,
                ),
                Some(_) => return Err(error("group `symbols`: `preset` must be a string")),
            }
        }
    };

    Ok(Theme {
        name: name.to_string(),
        core,
        transcript,
        prompt,
        status,
        surface,
        depth: ColorDepth::TrueColor,
        changes: ChangePalette::Theme,
        symbols,
    })
}

/// A `vars` value, which must name a concrete colour.
fn concrete_color(value: &Value) -> Result<Color, String> {
    match value {
        Value::String(text) if text.is_empty() => Ok(Color::Reset),
        Value::String(text) if text.starts_with('#') => parse_hex(text),
        Value::String(text) => Err(format!(
            "`{text}` is not a colour; a vars entry cannot name another var"
        )),
        Value::Number(number) => parse_index(number),
        _ => Err("expected \"#RRGGBB\", a 0-255 index or \"\"".to_string()),
    }
}

/// A `colors` value, which may also name a `vars` entry.
fn resolve_color(value: &Value, vars: &BTreeMap<&str, Color>) -> Result<Color, String> {
    match value {
        Value::String(text) if text.is_empty() => Ok(Color::Reset),
        Value::String(text) if text.starts_with('#') => parse_hex(text),
        Value::String(text) => vars
            .get(text.as_str())
            .copied()
            .ok_or_else(|| format!("`{text}` is not a declared var")),
        Value::Number(number) => parse_index(number),
        _ => Err("expected \"#RRGGBB\", a 0-255 index, a var name or \"\"".to_string()),
    }
}

/// `"#RRGGBB"` to `Color::Rgb`.
fn parse_hex(text: &str) -> Result<Color, String> {
    let digits = &text[1..];
    if digits.len() != 6 || !digits.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err(format!("`{text}` is not a #RRGGBB colour"));
    }
    let value =
        u32::from_str_radix(digits, 16).map_err(|problem| format!("`{text}` is not a #RRGGBB colour: {problem}"))?;
    Ok(Color::Rgb(
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

/// A 0-255 palette index to `Color::Indexed`.
fn parse_index(number: &serde_json::Number) -> Result<Color, String> {
    let index = number
        .as_u64()
        .ok_or_else(|| format!("`{number}` is not a non-negative index"))?;
    let index = u8::try_from(index).map_err(|_| format!("`{index}` is outside 0-255"))?;
    Ok(Color::Indexed(index))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A theme naming only the twenty required tokens, as every theme written
    /// before the surface tokens does.
    const REQUIRED_ONLY: &str = r##"{
        "name": "plain",
        "colors": {
            "accent": "#7aa2f7", "border": "#3b4261", "muted": "#8890bd", "text": "#c0caf5",
            "success": "#9ece6a", "warning": "#e0af68", "error": "#f7768e",
            "user_text": "#7dcfff", "assistant_text": "#c0caf5", "tool_title": "#bb9af7",
            "tool_running": "#e0af68", "tool_done": "#9ece6a", "tool_error": "#f7768e", "notice": "#8890bd",
            "prompt_border": "#7aa2f7", "prompt_text": "#c0caf5", "selected_bg": "#283457",
            "status_bg": "#1f2335", "status_text": "#c0caf5", "status_accent": "#7aa2f7"
        }
    }"##;

    #[test]
    fn a_theme_without_surface_tokens_derives_them() {
        let theme = parse(REQUIRED_ONLY, "plain.json").unwrap();
        assert_eq!(theme.surface.surface, Color::Rgb(0x1f, 0x23, 0x35));
        assert_eq!(theme.surface.heading, Color::Rgb(0x7a, 0xa2, 0xf7));
        assert_eq!(theme.surface.code, Color::Rgb(0xbb, 0x9a, 0xf7));
        assert_ne!(theme.surface.diff_add_bg, theme.surface.diff_remove_bg);
        assert_eq!(theme.depth, ColorDepth::TrueColor);
    }

    #[test]
    fn a_named_surface_token_wins_over_the_derived_one() {
        let text = REQUIRED_ONLY.replace("\"status_bg\"", "\"surface\": \"#101010\", \"status_bg\"");
        let theme = parse(&text, "plain.json").unwrap();
        assert_eq!(theme.surface.surface, Color::Rgb(0x10, 0x10, 0x10));
    }

    #[test]
    fn a_broken_surface_token_names_itself() {
        let text = REQUIRED_ONLY.replace("\"status_bg\"", "\"surface\": \"#zzzzzz\", \"status_bg\"");
        let error = parse(&text, "plain.json").unwrap_err();
        assert!(error.contains("colors.surface"), "{error}");
    }

    /// WCAG relative luminance of an RGB colour.
    fn luminance(color: Color) -> Option<f64> {
        let Color::Rgb(red, green, blue) = color else {
            return None;
        };
        let channel = |value: u8| {
            let value = f64::from(value) / 255.0;
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        Some(0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue))
    }

    fn contrast(a: Color, b: Color) -> Option<f64> {
        let (a, b) = (luminance(a)?, luminance(b)?);
        let (light, dark) = if a > b { (a, b) } else { (b, a) };
        Some((light + 0.05) / (dark + 0.05))
    }

    #[test]
    fn every_built_in_theme_keeps_text_readable_on_its_surfaces() {
        for name in BUILTIN_NAMES {
            let theme = parse(builtin_source(name).unwrap(), name).unwrap();
            let surface = theme.surface;
            let pairs = [
                ("text on surface", theme.core.text, surface.surface, 4.5),
                ("text on raised surface", theme.core.text, surface.surface_raised, 4.5),
                ("text on added emphasis", theme.core.text, surface.diff_add_emph, 4.5),
                (
                    "text on removed emphasis",
                    theme.core.text,
                    surface.diff_remove_emph,
                    4.5,
                ),
                ("success on added line", theme.core.success, surface.diff_add_bg, 3.0),
                ("error on removed line", theme.core.error, surface.diff_remove_bg, 3.0),
            ];
            for (what, foreground, background, floor) in pairs {
                if let Some(ratio) = contrast(foreground, background) {
                    assert!(ratio >= floor, "{name}: {what} is {ratio:.2}:1, below {floor}:1");
                }
            }
        }
    }

    #[test]
    fn the_default_themes_keep_secondary_text_readable() {
        for name in ["dark", "light"] {
            let theme = parse(builtin_source(name).unwrap(), name).unwrap();
            for (face, background) in [
                ("surface", theme.surface.surface),
                ("status line", theme.status.status_bg),
            ] {
                let ratio = contrast(theme.core.muted, background).unwrap();
                assert!(ratio >= 4.5, "{name}: muted on {face} is {ratio:.2}:1");
            }
        }
    }
}
