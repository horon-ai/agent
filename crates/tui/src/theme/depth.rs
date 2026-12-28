//! How many colours the terminal shows, and a theme brought down to them.
//!
//! Every built-in theme is written in exact RGB. A terminal that understands
//! 24-bit colour shows it as written; one limited to the 256-colour palette or
//! to the sixteen ANSI colours needs each colour chosen again, and a reader who
//! set `NO_COLOR` asked for none at all. [`ColorDepth::detect`] reads the
//! terminal's own signals once, `appearance.colors` can name the depth instead,
//! and [`adapt`] returns a copy of the theme the renderer can draw as it is.
//!
//! The mapping is by role, not by distance alone. Background surfaces are
//! subtle on purpose, so a nearest-colour search sends them all to the same
//! palette entry; at 256 colours they take fixed entries that stay apart, and
//! at 16 colours they are dropped, because the sixteen colours have no shade
//! subtle enough to sit behind text. Structure then rests on the rails and
//! glyphs, which every depth draws.

use ratatui::style::Color;

use super::schema::Theme;

/// The colours a terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDepth {
    /// 24-bit RGB, the themes as written.
    TrueColor,
    /// The xterm 256-colour palette.
    Ansi256,
    /// The sixteen ANSI colours.
    Ansi16,
    /// No colour: text attributes only.
    None,
}

impl ColorDepth {
    /// Read the depth from the environment the client runs in.
    ///
    /// `NO_COLOR` with any non-empty value turns colour off, as the convention
    /// says; an empty value leaves it on. `COLORTERM=truecolor` (or `24bit`)
    /// and the terminals known to draw RGB keep the themes exact. A `TERM`
    /// naming 256 colours gets the palette, `dumb` gets none, and anything
    /// else the sixteen ANSI colours.
    pub fn detect(var: impl Fn(&str) -> Option<String>) -> Self {
        if var("NO_COLOR").is_some_and(|value| !value.is_empty()) {
            return Self::None;
        }
        let term = var("TERM");
        let term = term.as_deref().unwrap_or("");
        if term == "dumb" {
            return Self::None;
        }
        let colorterm = var("COLORTERM");
        let colorterm = colorterm.as_deref().unwrap_or("").to_ascii_lowercase();
        if colorterm == "truecolor" || colorterm == "24bit" {
            return Self::TrueColor;
        }
        // Terminals that draw RGB but do not always export `COLORTERM`.
        if var("WT_SESSION").is_some() {
            return Self::TrueColor;
        }
        if let Some(program) = var("TERM_PROGRAM")
            && matches!(
                program.to_ascii_lowercase().as_str(),
                "iterm.app" | "wezterm" | "ghostty" | "vscode" | "tern"
            )
        {
            return Self::TrueColor;
        }
        // A terminal's own entry names it even over SSH, where `COLORTERM`
        // is rarely forwarded: these draw RGB.
        if term.contains("truecolor")
            || term.ends_with("-direct")
            || matches!(term, "xterm-ghostty" | "xterm-kitty" | "alacritty" | "foot" | "wezterm")
        {
            return Self::TrueColor;
        }
        if term.contains("256color") {
            return Self::Ansi256;
        }
        Self::Ansi16
    }

    /// Whether a selected row can be marked with a background colour; below
    /// 256 colours it is reversed instead.
    pub fn has_backgrounds(self) -> bool {
        matches!(self, Self::TrueColor | Self::Ansi256)
    }
}

/// What `appearance.colors` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSetting {
    /// Read the terminal's signals.
    Auto,
    /// This depth, whatever the terminal says.
    Fixed(ColorDepth),
}

impl ColorSetting {
    /// The values the setting accepts, in pick-list order.
    pub const VALUES: &'static [&'static str] = &["auto", "truecolor", "256", "16", "none"];

    /// Parse a settings value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "truecolor" => Some(Self::Fixed(ColorDepth::TrueColor)),
            "256" => Some(Self::Fixed(ColorDepth::Ansi256)),
            "16" => Some(Self::Fixed(ColorDepth::Ansi16)),
            "none" => Some(Self::Fixed(ColorDepth::None)),
            _ => None,
        }
    }

    /// The depth this setting resolves to in the current process.
    pub fn resolve(self) -> ColorDepth {
        match self {
            Self::Fixed(depth) => depth,
            // A variable that is unset or not text says nothing about colour.
            Self::Auto => {
                ColorDepth::detect(|name| std::env::var_os(name).and_then(|value| value.to_str().map(str::to_owned)))
            }
        }
    }
}

/// The part a colour plays, which decides how it survives a smaller palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Ordinary text in the terminal's own colour.
    Text,
    /// Secondary text and lines.
    Quiet,
    /// The theme's attention colour.
    Accent,
    /// A positive outcome.
    Good,
    /// Something worth noticing.
    Warn,
    /// A failure.
    Bad,
    /// A message the user sent, and links.
    Cyan,
    /// Tool names and inline code.
    Magenta,
    /// A surface behind text: the user message, a popup, a code block.
    Surface,
    /// A second, raised surface.
    Raised,
    /// The background of a selected row.
    Selected,
    /// A tinted card behind a running, failed or waiting tool call.
    Card,
    /// The background of an added line.
    AddBg,
    /// The background of a removed line.
    RemoveBg,
    /// The background of the changed span inside an added line.
    AddEmph,
    /// The background of the changed span inside a removed line.
    RemoveEmph,
}

/// A copy of `theme` drawn with what `depth` can show.
pub fn adapt(theme: &Theme, depth: ColorDepth) -> Theme {
    let mut out = theme.clone();
    out.depth = depth;
    if depth == ColorDepth::TrueColor {
        return out;
    }
    let light = is_light(theme.surface.surface);
    let map = |color: Color, role: Role| adapt_color(color, role, depth, light);
    let core = &mut out.core;
    core.accent = map(core.accent, Role::Accent);
    core.border = map(core.border, Role::Quiet);
    core.muted = map(core.muted, Role::Quiet);
    core.text = map(core.text, Role::Text);
    core.success = map(core.success, Role::Good);
    core.warning = map(core.warning, Role::Warn);
    core.error = map(core.error, Role::Bad);
    let transcript = &mut out.transcript;
    transcript.user_text = map(transcript.user_text, Role::Cyan);
    transcript.assistant_text = map(transcript.assistant_text, Role::Text);
    transcript.tool_title = map(transcript.tool_title, Role::Magenta);
    transcript.tool_running = map(transcript.tool_running, Role::Warn);
    transcript.tool_done = map(transcript.tool_done, Role::Good);
    transcript.tool_error = map(transcript.tool_error, Role::Bad);
    transcript.notice = map(transcript.notice, Role::Quiet);
    let prompt = &mut out.prompt;
    prompt.prompt_border = map(prompt.prompt_border, Role::Accent);
    prompt.prompt_text = map(prompt.prompt_text, Role::Text);
    prompt.selected_bg = map(prompt.selected_bg, Role::Selected);
    let status = &mut out.status;
    status.status_bg = map(status.status_bg, Role::Surface);
    status.status_text = map(status.status_text, Role::Text);
    status.status_accent = map(status.status_accent, Role::Accent);
    let surface = &mut out.surface;
    surface.surface = map(surface.surface, Role::Surface);
    surface.surface_raised = map(surface.surface_raised, Role::Raised);
    surface.card_running = map(surface.card_running, Role::Card);
    surface.card_error = map(surface.card_error, Role::Card);
    surface.card_waiting = map(surface.card_waiting, Role::Card);
    surface.dim = map(surface.dim, Role::Quiet);
    surface.heading = map(surface.heading, Role::Accent);
    surface.link = map(surface.link, Role::Cyan);
    surface.code = map(surface.code, Role::Magenta);
    surface.diff_add_bg = map(surface.diff_add_bg, Role::AddBg);
    surface.diff_remove_bg = map(surface.diff_remove_bg, Role::RemoveBg);
    surface.diff_add_emph = map(surface.diff_add_emph, Role::AddEmph);
    surface.diff_remove_emph = map(surface.diff_remove_emph, Role::RemoveEmph);
    surface.syntax_keyword = map(surface.syntax_keyword, Role::Magenta);
    surface.syntax_string = map(surface.syntax_string, Role::Good);
    surface.syntax_number = map(surface.syntax_number, Role::Warn);
    surface.syntax_comment = map(surface.syntax_comment, Role::Quiet);
    surface.syntax_function = map(surface.syntax_function, Role::Accent);
    surface.syntax_type = map(surface.syntax_type, Role::Cyan);
    out
}

/// One colour of a theme at `depth`, by the part it plays.
fn adapt_color(color: Color, role: Role, depth: ColorDepth, light: bool) -> Color {
    match depth {
        ColorDepth::TrueColor => color,
        ColorDepth::None => Color::Reset,
        ColorDepth::Ansi16 => match role {
            Role::Text => Color::Reset,
            Role::Quiet => Color::DarkGray,
            // The dark blue of most 16-colour palettes is barely readable on a
            // dark background, so a dark theme takes the bright one.
            Role::Accent if light => Color::Blue,
            Role::Accent => Color::LightBlue,
            Role::Good => Color::Green,
            Role::Warn => Color::Yellow,
            Role::Bad => Color::Red,
            Role::Cyan => Color::Cyan,
            Role::Magenta => Color::Magenta,
            Role::Surface
            | Role::Raised
            | Role::Selected
            | Role::Card
            | Role::AddBg
            | Role::RemoveBg
            | Role::AddEmph
            | Role::RemoveEmph => Color::Reset,
        },
        // A colour the theme already wrote as a palette index or as the
        // terminal's own (`""`) is kept: the fixed entries below stand in for
        // RGB faces only, so a light terminal's default background is never
        // replaced by a dark palette entry.
        ColorDepth::Ansi256 if !matches!(color, Color::Rgb(..)) => color,
        ColorDepth::Ansi256 => match role {
            Role::Card => Color::Reset,
            Role::Surface => Color::Indexed(if light { 255 } else { 235 }),
            Role::Raised => Color::Indexed(if light { 254 } else { 236 }),
            Role::Selected => Color::Indexed(if light { 253 } else { 237 }),
            Role::AddBg => Color::Indexed(if light { 194 } else { 22 }),
            Role::RemoveBg => Color::Indexed(if light { 224 } else { 52 }),
            Role::AddEmph => Color::Indexed(if light { 157 } else { 28 }),
            Role::RemoveEmph => Color::Indexed(if light { 217 } else { 88 }),
            _ => nearest_256(color),
        },
    }
}

/// A colour the renderer holds as a constant, brought down to `depth` as a
/// foreground in the given hue family.
///
/// For the few colours that live in code rather than in a theme file, such as
/// the accessible change pair, so they follow the same depth as the theme.
pub fn adapt_foreground(color: Color, depth: ColorDepth, fallback: Color) -> Color {
    match depth {
        ColorDepth::TrueColor => color,
        ColorDepth::Ansi256 => nearest_256(color),
        ColorDepth::Ansi16 => fallback,
        ColorDepth::None => Color::Reset,
    }
}

/// The xterm 256-colour entry closest to `color`; anything but RGB is kept.
pub fn nearest_256(color: Color) -> Color {
    let Color::Rgb(red, green, blue) = color else {
        return color;
    };
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let level = |value: u8| {
        LEVELS
            .iter()
            .enumerate()
            .min_by_key(|(_, level)| (i32::from(**level) - i32::from(value)).abs())
            .map_or(0, |(index, _)| index)
    };
    let (r, g, b) = (level(red), level(green), level(blue));
    let cube = 16 + 36 * r + 6 * g + b;
    let cube_rgb = (LEVELS[r], LEVELS[g], LEVELS[b]);
    // The grey ramp is 24 steps from 8 to 238.
    let average = (u16::from(red) + u16::from(green) + u16::from(blue)) / 3;
    let step = (average.saturating_sub(3) / 10).min(23) as u8;
    let gray_level = 8 + 10 * step;
    let gray = 232 + usize::from(step);
    let distance = |(r2, g2, b2): (u8, u8, u8)| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(red, r2) + d(green, g2) + d(blue, b2)
    };
    if distance((gray_level, gray_level, gray_level)) < distance(cube_rgb) {
        Color::Indexed(gray as u8)
    } else {
        Color::Indexed(cube as u8)
    }
}

/// The sixteen-colour ANSI palette entry closest to `color`; non-RGB colours
/// outside the 16-colour set fall back to `Color::Reset`.
pub fn nearest_16(color: Color) -> Color {
    let Color::Rgb(red, green, blue) = color else {
        return match color {
            Color::Indexed(index) if index >= 16 => Color::Reset,
            other => other,
        };
    };
    const ANSI16: [(Color, u8, u8, u8); 16] = [
        (Color::Black, 0, 0, 0),
        (Color::Red, 170, 0, 0),
        (Color::Green, 0, 170, 0),
        (Color::Yellow, 170, 85, 0),
        (Color::Blue, 0, 0, 170),
        (Color::Magenta, 170, 0, 170),
        (Color::Cyan, 0, 170, 170),
        (Color::Gray, 170, 170, 170),
        (Color::DarkGray, 85, 85, 85),
        (Color::LightRed, 255, 85, 85),
        (Color::LightGreen, 85, 255, 85),
        (Color::LightYellow, 255, 255, 85),
        (Color::LightBlue, 85, 85, 255),
        (Color::LightMagenta, 255, 85, 255),
        (Color::LightCyan, 85, 255, 255),
        (Color::White, 255, 255, 255),
    ];
    ANSI16
        .into_iter()
        .min_by_key(|(_, r2, g2, b2)| {
            let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
            d(red, *r2) + d(green, *g2) + d(blue, *b2)
        })
        .map_or(Color::Reset, |(entry, ..)| entry)
}

/// Whether a surface colour is light, so its fixed palette entries are too.
fn is_light(color: Color) -> bool {
    match color {
        Color::Rgb(red, green, blue) => u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114 > 128_000,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::schema::{BUILTIN_DARK, BUILTIN_LIGHT, parse};

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn detection_follows_the_terminal_signals() {
        assert_eq!(
            ColorDepth::detect(env(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])),
            ColorDepth::None
        );
        assert_eq!(
            ColorDepth::detect(env(&[("NO_COLOR", ""), ("COLORTERM", "truecolor")])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect(env(&[("COLORTERM", "24bit")])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect(env(&[("TERM", "xterm-256color")])),
            ColorDepth::Ansi256
        );
        assert_eq!(ColorDepth::detect(env(&[("TERM", "xterm")])), ColorDepth::Ansi16);
        assert_eq!(ColorDepth::detect(env(&[("TERM", "dumb")])), ColorDepth::None);
        assert_eq!(
            ColorDepth::detect(env(&[
                ("TERM", "dumb"),
                ("COLORTERM", "truecolor"),
                ("TERM_PROGRAM", "tern"),
            ])),
            ColorDepth::None
        );
        assert_eq!(
            ColorDepth::detect(env(&[("TERM", "xterm-ghostty")])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect(env(&[("TERM", "xterm-direct")])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect(env(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "ghostty")])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect(env(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "tern")])),
            ColorDepth::TrueColor
        );
    }

    #[test]
    fn the_setting_names_every_depth() {
        assert_eq!(ColorSetting::parse("auto"), Some(ColorSetting::Auto));
        assert_eq!(
            ColorSetting::parse("256"),
            Some(ColorSetting::Fixed(ColorDepth::Ansi256))
        );
        assert_eq!(ColorSetting::parse("none"), Some(ColorSetting::Fixed(ColorDepth::None)));
        assert_eq!(ColorSetting::parse("millions"), None);
    }

    #[test]
    fn rgb_maps_to_the_nearest_palette_entry() {
        assert_eq!(nearest_256(Color::Rgb(0x7a, 0xa2, 0xf7)), Color::Indexed(111));
        assert_eq!(nearest_256(Color::Rgb(0, 0, 0)), Color::Indexed(16));
        assert_eq!(nearest_256(Color::Rgb(0x80, 0x80, 0x80)), Color::Indexed(244));
        assert_eq!(nearest_256(Color::Indexed(5)), Color::Indexed(5));
    }

    #[test]
    fn a_256_colour_theme_keeps_surfaces_apart_and_drops_cards() {
        let dark = parse(BUILTIN_DARK, "dark.json").unwrap();
        let theme = adapt(&dark, ColorDepth::Ansi256);
        assert_eq!(theme.surface.surface, Color::Indexed(235));
        assert_eq!(theme.surface.card_running, Color::Reset);
        assert_ne!(theme.surface.diff_add_bg, theme.surface.diff_remove_bg);
        assert_eq!(theme.core.accent, Color::Indexed(111));
        let light = adapt(&parse(BUILTIN_LIGHT, "light.json").unwrap(), ColorDepth::Ansi256);
        assert_eq!(light.surface.surface, Color::Indexed(255));
    }

    #[test]
    fn sixteen_colours_keep_roles_and_drop_backgrounds() {
        let theme = adapt(&parse(BUILTIN_DARK, "dark.json").unwrap(), ColorDepth::Ansi16);
        assert_eq!(theme.core.error, Color::Red);
        assert_eq!(theme.core.success, Color::Green);
        assert_eq!(theme.core.accent, Color::LightBlue);
        let light = adapt(&parse(BUILTIN_LIGHT, "light.json").unwrap(), ColorDepth::Ansi16);
        assert_eq!(light.core.accent, Color::Blue);
        assert_eq!(theme.core.text, Color::Reset);
        assert_eq!(theme.prompt.selected_bg, Color::Reset);
        assert_eq!(theme.surface.diff_add_emph, Color::Reset);
        assert_eq!(
            theme.selected(),
            ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::REVERSED)
        );
    }

    #[test]
    fn a_256_colour_terminal_keeps_colours_the_theme_wrote_as_its_own() {
        let mut theme = parse(BUILTIN_DARK, "dark.json").unwrap();
        theme.status.status_bg = Color::Reset;
        theme.surface.surface = Color::Indexed(17);
        let adapted = adapt(&theme, ColorDepth::Ansi256);
        assert_eq!(adapted.status.status_bg, Color::Reset);
        assert_eq!(adapted.surface.surface, Color::Indexed(17));
    }

    #[test]
    fn no_colour_leaves_every_token_to_the_terminal() {
        let theme = adapt(&parse(BUILTIN_DARK, "dark.json").unwrap(), ColorDepth::None);
        assert_eq!(theme.core.error, Color::Reset);
        assert_eq!(theme.transcript.user_text, Color::Reset);
        assert_eq!(theme.surface.surface, Color::Reset);
        assert_eq!(theme.status.status_bg, Color::Reset);
    }

    #[test]
    fn nearest_16_maps_rgb_to_ansi16_and_never_emits_rgb_or_256_index() {
        assert_eq!(nearest_16(Color::Rgb(200, 10, 40)), Color::Red);
        assert_eq!(nearest_16(Color::Rgb(85, 85, 255)), Color::LightBlue);
        assert_eq!(nearest_16(Color::Rgb(255, 255, 255)), Color::White);
        assert_eq!(nearest_16(Color::Rgb(0, 0, 0)), Color::Black);
        assert_eq!(nearest_16(Color::Indexed(12)), Color::Indexed(12));
        assert_eq!(nearest_16(Color::Indexed(196)), Color::Reset);
    }
}
