//! `/help` and the slash popup: the two places the client lists what it can do.
//!
//! Both listings are built here rather than where they are drawn, so the
//! columns come out one width, the popup stays inside the pane, and what the
//! interface says can be tested without a terminal.
//!
//! Every key in the listing comes from the map in force. A listing written as
//! text would keep naming `esc` after the user rebound the action to `ctrl+x`,
//! which is worse than saying nothing: the one place that claims to explain the
//! keys would be wrong.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::commands::{Entry, Group, Registry};
use crate::keys::{ACTIONS, Bindings};
use crate::theme::{Symbols, Theme};

/// Program usage, printed by `--help` and after an argument error.
pub const USAGE: &str = "\
horon-tui - terminal client for the horon-agent harness

Usage: horon-tui [--socket <path>] [--session <id> | --resume] [--cwd <dir>]
                 [--add-dir <dir>]... [--config <file>]... [--gallery[=<scene>]]
                 [--language <auto|en|ko|jp|zh|es>] [--timezone <tz>]
                 [--model-preset <name>] [--model <name>]
                 [--plan] [--goal <objective> --goal-budget <tokens>]
                 [--motion <full|reduced|static>]
                 [--spinner-interval <ms>] [--max-fps <n>]
                 [--hide-thinking] [--no-title]

Options:
  --socket <path>           Harness API socket to connect to (default: the
                            resolved harness socket for this user)
  --session <id>            Attach to an existing session instead of creating one
  --resume                  Open the list of this directory's main sessions
                            on start, as /resume does, to pick one to continue
  --plan                    Start a newly created session in read-only plan mode
  --goal <objective>        Attach a goal when creating a new session
  --goal-budget <tokens>    Set the new goal's token ceiling
  --model-preset <name>     Apply a model preset from [model_presets] to the
                            session before anything else
  --model <name>            Switch the session to this model, as /model does;
                            wins over the preset
  --cwd <dir>               Working directory for a newly created session
  --add-dir <dir>           Extra workspace directory for the session; must
                            exist, and repeats add several (repeatable)
  --config <file>           Extra settings file, read after the global and
                            project files and before the environment
                            (repeatable)
  --language <code|auto>    UI and agent response language for this launch:
                            auto (device default, fallback en), en, ko, jp,
                            zh or es (aliases: ja -> jp, cn -> zh)
  --timezone, --tz <tz>     IANA timezone for this launch (auto or e.g.
                            Asia/Seoul, America/New_York, UTC)
  --gallery[=<scene>]       Draw the built-in fixtures through the renderer and
                            leave; no socket is opened and no session is read.
                            Scenes: conversation, tools, error, prompt,
                            unicode, charts (default: conversation)
  --motion <mode>           full, reduced or static; overrides the `motion`
                            setting for this launch
  --spinner-interval <ms>   Milliseconds one spinner frame stays, 40 to 2000;
                            overrides `motion.spinner_interval`
  --max-fps <n>             Most frames a second a streaming turn draws, 1 to
                            240; overrides `motion.max_fps`
  --hide-thinking           Hide the model's reasoning for this session,
                            whatever `transcript.show_reasoning` says; ctrl+t
                            toggles it again
  --no-title                Leave the terminal window title alone for this launch
  -V, --version             Print the version and exit
  -h, --help                Print this help and exit

Gallery keys:
  n, Right, Tab     show the next fixture
  p, Left, BackTab  show the previous fixture
  q, Esc, Ctrl-C    leave

Keys:
  Enter, Alt+S   send the typed message (Enter sends off: use Alt+S)
  Alt-Enter      start a new line (Ctrl-J does the same; most terminals
                 send Shift-Enter as a plain Enter, which sends)
  Tab            complete the slash command, or fill a @path from the workspace
  Ctrl-Right     fill the draft with the local suggestion shown after the caret
  Ctrl-G         edit the draft in $VISUAL or $EDITOR, then load the saved text
  Esc            send the queued messages into the running turn, or
                 interrupt it when nothing is queued
  Ctrl-C         cancel a running turn, or leave when nothing is running
  Ctrl-D         delete at the cursor, or leave with an empty idle draft
  Ctrl-U, Ctrl-K delete from the start or the end of the line to the cursor
  Ctrl-W, Alt-Backspace  delete the word before the cursor
  Ctrl-R         search the drafts sent before this one
  PgUp, PgDn     scroll the transcript one page
  Shift-Up/Down  scroll the transcript one row
  Ctrl-End       follow the end of the conversation again
  Ctrl-L         redraw the screen without changing the draft or selection
  Ctrl-O         show or hide the whole output of the selected cut tool call
  Alt-T          hide or show the record of finished tool calls
  Shift-Tab      step to the next reasoning effort
  Ctrl-T         show or hide the model's reasoning for this session
  Alt-M          put this session in read-only plan mode, like /plan on
  Ctrl-Space     start or finish on-device voice input; /voice has the rest
                 (consent, stop, cancel, say <text>, read, status)
  Alt-V          toggle opt-in real-time live voice mode or capture; /live
                 has the rest (Ctrl-L stays redraw; remappable in keybindings.toml)
  Alt-P          pick the model this session uses
  Ctrl-P         step forward through models.shortlist (Ctrl-Alt-P moves back)
  Alt-D          copy the draft to the terminal clipboard
  Alt-K          copy the line under the cursor to the terminal clipboard
  Alt-L          copy the last answer to the terminal clipboard
  Alt-C          copy the newest code block to the terminal clipboard
  While a replay plays, space pauses, left/right seek five seconds,
  +/- change the speed, home/end jump to the start or the end, up/down
  or page up/down scroll, and esc or q stops it.
  Bindings are remapped in $HORON_HOME/keybindings.toml, and /help lists
  the keys in force. Copying uses the terminal's OSC 52 sequence: a
  terminal or a multiplexer that does not take it keeps the text on
  screen for selection. HORON_TUI_OSC52=0 turns copying off, and
  HORON_TUI_OSC52=1 sends it anyway for a multiplexer or ssh session that
  was configured to forward it.

Commands:
  /help          list the commands (built-in, harness, command files),
                 the skills and the keys in force; /help <command>
                 describes one of them
  /archived      list archived sessions in this directory; Enter restores one
  /artifact [id] open a retained artifact of this session in $VISUAL or
                 $EDITOR, as a private copy; with no id, list them
  /clear         clear only the transcript pane
  /clear-context start fresh model context and keep the saved conversation
  /commit [msg]  review the staged set and commit it after a second line; never pushes
  /compact       summarize older model context and keep the saved conversation
  /copy [last|code]
                 open the list of recent answers and code blocks, or copy
                 the last answer or the newest code block
  /diff          show the staged and unstaged changes in the session's workspace
  /effort        set the reasoning effort, or pick one from the ladder
  /exit          leave, the same as /quit
  /export <path> write this session's transcript as a standalone offline HTML report
  /fork          start a separate session from a saved history point
  /jobs          list this session's background work, and cancel a terminal
                 with Delete
  /keys          list the keys in force and what each does
  /language [ui <code>|reply <code>|status]
                 choose TUI or reply language independently,
                 or open the display-language picker
  /links         list the http(s) links in recent answers and open one
  /live [consent|forget|start|talk|end|stop|reconnect|leave|status]
                 opt-in real-time voice session adapter with text fallback
  /mcp [probe <server>] list trusted MCP servers or test one connection
  /model [name]  pick a model from a list, or switch to the one named
  /new           start a new session in this directory
  /note [action] note, list or remove a local note on a transcript message
  /pin [id]      keep a session at the top of the session list, or pin the
                 one attached
  /queue         edit, remove or reorder the messages waiting for the turn to end
  /quit          leave
  /record [path] record the conversation to a local file (stop, status)
  /rename <title> save a title for the current session
  /replay [path] play a recording, or the newest one (esc or q stops)
  /resume [id]   pick a main session or resume any session by ID
  /settings      open the settings screen, generated from the registry
  /side [question]
                 ask a separate read-only session a question
  /skills        list the skills the harness reports, and put one in the
                 draft
  /stats         show the attached session's recorded token usage
  /swarm         list this session's swarm children and parent, and attach to one
  /switch [name] switch the model, or pick one from the list (same as /model)
  /tools         browse the current session's enabled tools
  /unpin [id]    take a session out of the pinned group
  /update        install the latest release and keep open sessions connected
  /voice [consent|forget|stop|cancel|say <text>|read|status]
                 on-device speech: consent to capture, dictate into the
                 draft (not sent), or speak text locally
  //text         send the literal message /text

Local shell (runs in this terminal, in the client's working directory; never
sent to the model, the session or the daemon):
  !command       run command and keep its output in the transcript
  !!command      run command without keeping the command or its output
                 (exit status is still shown); esc stops a command, and
                 one that runs for 10s is stopped
";

/// Rows the popup may show at once.
///
/// A full list of commands would cover the conversation it is being typed
/// over; eight rows is one screenful of choices next to the draft.
pub const POPUP_ROWS: usize = 8;

/// Spaces between the two columns of a listing.
const GAP: usize = 2;

/// The command here that does what other terminal agents call `name`, for a
/// name too far from ours to pass for a typo.
fn own_name(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "config" | "statusline" | "theme" | "themes" | "vim" => "settings",
        "bashes" | "tasks" => "jobs",
        "checkpoint" | "rewind" | "undo" => "fork",
        "cost" | "tokens" | "usage" => "stats",
        "history" | "sessions" => "resume",
        "keybindings" | "keymap" | "shortcuts" => "keys",
        "models" => "model",
        "reset" => "new",
        "status" => "session",
        "title" => "rename",
        "upgrade" => "update",
        _ => return None,
    })
}

/// Localized unknown-command message shared by `/help` and the resolver.
pub(crate) fn unknown_in(lang: horon_agent_tool_types::Language, name: &str, entries: &[Entry]) -> String {
    let mut text = crate::i18n::ui(lang, crate::i18n::UiKey::HelpUnknownCommand).replace("{name}", name);
    let names = || entries.iter().map(|entry| entry.name.as_str());
    let same_job = names().find(|own| Some(*own) == own_name(name));
    if let Some(meant) = same_job.or_else(|| crate::fuzzy::closest(name, names())) {
        text.push_str(&crate::i18n::help_catalog::did_you_mean(lang, meant));
    }
    text
}

/// `/help <command>`: one command's label, description and group, localized.
///
/// `name` carries no leading slash; the caller strips it so a `/model` typed
/// after `/help` reads the same as `model`. A name nothing answers to gives
/// `None`, which the caller shows as [`unknown_in`] rather than as an empty
/// help block that would look like success.
pub(crate) fn detail_in(lang: horon_agent_tool_types::Language, entries: &[Entry], name: &str) -> Option<String> {
    // The command `resolve` would answer, not the first row that happens to
    // carry the name: a command file outranks the harness's own commands, and a
    // built-in outranks both.
    let entry = entries
        .iter()
        .filter(|entry| entry.name == name)
        .min_by_key(|entry| match entry.group {
            Group::Builtin => 0,
            Group::File if !entry.shadowed => 1,
            Group::Harness => 2,
            Group::File => 3,
            Group::Skill | Group::Path | Group::Argument => 4,
        })?;
    let description = if entry.description.is_empty() {
        entry.label()
    } else {
        format!("{}  {}", entry.label(), entry.description)
    };
    let group_prefix = crate::i18n::ui(lang, crate::i18n::UiKey::HelpGroupPrefix);
    let mut lines = vec![
        description,
        group_prefix.replace("{group}", header_in(lang, entry.group)),
    ];
    let shadowed = entries.iter().any(|other| other.name == name && other.shadowed);
    if shadowed {
        lines.push(crate::i18n::ui(lang, crate::i18n::UiKey::HelpShadowedDetail).replace("{name}", name));
    }
    Some(lines.join("\n"))
}

/// One row of a two-column listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The name or key column.
    pub left: String,
    /// What it does; empty when nothing says.
    pub right: String,
}

/// The `/help` text: commands by source, then the keys in force.
pub fn text(entries: &[Entry], bindings: &Bindings) -> String {
    text_in(horon_agent_tool_types::Language::En, entries, bindings)
}

/// Localized `/help` text: commands by source, then the keys in force.
pub fn text_in(lang: horon_agent_tool_types::Language, entries: &[Entry], bindings: &Bindings) -> String {
    let commands = command_rows(entries);
    let width = column(&commands);
    let mut lines: Vec<String> = Vec::with_capacity(commands.len() + 3);
    let has_files = entries.iter().any(|entry| entry.group == Group::File);
    let no_command_files = crate::i18n::ui(lang, crate::i18n::UiKey::HelpNoCommandFiles);
    let shadowed_label = crate::i18n::ui(lang, crate::i18n::UiKey::HelpShadowed);
    let mut group = None;
    for (entry, row) in entries.iter().zip(commands.iter()) {
        if group != Some(entry.group) {
            // The notice about command files stands where the file section
            // would be, so a skills section after it still reads as its own.
            if !has_files && entry.group == Group::Skill {
                lines.push(no_command_files.to_string());
            }
            group = Some(entry.group);
            lines.push(format!("{}:", header_in(lang, entry.group)));
        }
        let mut line = aligned(row, width);
        if entry.shadowed {
            line.push_str(shadowed_label);
        }
        lines.push(line);
    }
    let has_skills = entries.iter().any(|entry| entry.group == Group::Skill);
    if !has_files && !has_skills {
        lines.push(no_command_files.to_string());
    }
    let keys = key_text_in(lang, bindings);
    lines.push(keys);
    lines.join("\n")
}

/// Localized `/keys` listing.
pub(crate) fn key_text_in(lang: horon_agent_tool_types::Language, bindings: &Bindings) -> String {
    let rows = key_rows_in(lang, bindings);
    let width = column(&rows);
    let mut lines: Vec<String> = Vec::with_capacity(rows.len() + 1);
    lines.push(format!(
        "{}:",
        crate::i18n::ui(lang, crate::i18n::UiKey::HelpKeysHeader)
    ));
    lines.extend(rows.iter().map(|row| aligned(row, width)));
    lines.join("\n")
}

/// What `/keys <text>` shows: the keys whose name, action or description holds
/// `text`, each with the name that `keybindings.toml` calls its action.
pub(crate) fn find_keys_in(lang: horon_agent_tool_types::Language, bindings: &Bindings, text: &str) -> Option<String> {
    let wanted = text.to_lowercase();
    let rows: Vec<Row> = ACTIONS
        .iter()
        .zip(key_rows_in(lang, bindings))
        .filter(|(spec, row)| {
            [spec.id, &row.left, &row.right]
                .iter()
                .any(|column| column.to_lowercase().contains(&wanted))
        })
        .map(|(spec, row)| Row {
            left: format!("{} = {}", spec.id, row.left),
            right: row.right,
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let width = column(&rows);
    let header = crate::i18n::ui(lang, crate::i18n::UiKey::HelpKeysHeader);
    let lines = rows.iter().map(|row| format!("\n{}", aligned(row, width)));
    Some(format!("{header}:{}", lines.collect::<String>()))
}

/// Every command as one row, in the order the sections print them.
pub fn command_rows(entries: &[Entry]) -> Vec<Row> {
    entries
        .iter()
        .map(|entry| Row {
            left: entry.label(),
            right: entry.description.clone(),
        })
        .collect()
}

/// Every action as one row: the keys it answers to now, and what it does.
///
/// The order is [`ACTIONS`] order, which is also the order a conflict is settled
/// in, so the listing explains the map as it stands rather than a copy of it.
pub fn key_rows(bindings: &Bindings) -> Vec<Row> {
    key_rows_in(horon_agent_tool_types::Language::En, bindings)
}

/// Localized keybinding rows for `/keys` and `/help`.
pub fn key_rows_in(lang: horon_agent_tool_types::Language, bindings: &Bindings) -> Vec<Row> {
    let unbound = crate::i18n::ui(lang, crate::i18n::UiKey::HelpUnbound);
    ACTIONS
        .iter()
        .map(|spec| {
            let keys = bindings.keys_for(spec.id);
            let mut left = String::new();
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    left.push_str(", ");
                }
                left.push_str(&key.to_string());
            }
            if left.is_empty() {
                left.push_str(unbound);
            }
            Row {
                left,
                right: crate::i18n::action_desc(lang, spec.id).to_string(),
            }
        })
        .collect()
}

/// The heading of one group of commands.
fn header_in(lang: horon_agent_tool_types::Language, group: Group) -> &'static str {
    crate::i18n::help_group(lang, group)
}

/// The width the left column of a listing needs.
fn column(rows: &[Row]) -> usize {
    rows.iter()
        .map(|row| UnicodeWidthStr::width(row.left.as_str()))
        .max()
        .unwrap_or(0)
}

/// One row with its description in the column `width` wide.
fn aligned(row: &Row, width: usize) -> String {
    let mut line = String::with_capacity(width + row.right.len() + GAP + 2);
    line.push_str("  ");
    line.push_str(&row.left);
    line.push_str(&" ".repeat(width.saturating_sub(UnicodeWidthStr::width(row.left.as_str()))));
    if !row.right.is_empty() {
        line.push_str(&" ".repeat(GAP));
        line.push_str(&row.right);
    }
    line
}

/// The prefix a draft asks a popup for, if it asks for one.
///
/// Only the first word completes: once the draft has a space the argument
/// position is the user's to fill, and `//text` is the escape for a message that
/// starts with a slash rather than a command.
pub fn prefix(draft: &str) -> Option<&str> {
    let rest = draft.trim_start().strip_prefix('/')?;
    if rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// The command and the half-typed argument of a draft that has a name and a
/// space: `/model gp` is `("model", "gp")`.
///
/// Only the first argument word completes, and `//text` stays a message.
pub fn argument(draft: &str) -> Option<(&str, &str)> {
    let rest = draft.trim_start().strip_prefix('/')?;
    if rest.starts_with('/') {
        return None;
    }
    let (command, tail) = rest.split_once(char::is_whitespace)?;
    let tail = tail.trim_start();
    if command.is_empty() || tail.contains(char::is_whitespace) {
        return None;
    }
    Some((command, tail))
}

/// The commands a draft offers, best match first.
///
/// A shadowed command file is left out: the built-in answers that name, so
/// offering the file would offer a line that never runs.
///
/// The rank puts the names a prefix still spells out first, in name order, so
/// the rows a typed word used to offer are the first rows it offers now; the
/// names the letters only resemble follow, best first.
pub fn popup_matches(entries: &[Entry], needle: &str) -> Vec<Entry> {
    let mut matches: Vec<(i32, Entry)> = entries
        .iter()
        .filter(|entry| !entry.shadowed)
        .filter_map(|entry| {
            let found = crate::fuzzy::find(needle, &entry.name)?;
            Some((found.score, entry.clone()))
        })
        .collect();
    matches.sort_by(|(left_score, left), (right_score, right)| {
        right_score.cmp(left_score).then_with(|| left.name.cmp(&right.name))
    });
    // Equal names carry equal scores, so the duplicates a source can repeat sit
    // next to each other once the sort is done.
    matches.dedup_by(|(_, left), (_, right)| left.name == right.name);
    matches.into_iter().map(|(_, entry)| entry).collect()
}

/// Put the command the draft names exactly first.
///
/// A finished name keeps the list open, so the description of the command the
/// next `enter` runs stays in view, and that command is the selected row.
pub(crate) fn named_first(mut matches: Vec<Entry>, needle: &str) -> Vec<Entry> {
    if let Some(at) = matches.iter().position(|entry| entry.name == needle) {
        let named = matches.remove(at);
        matches.insert(0, named);
    }
    matches
}

/// Whether an argument value row needs another word typed before its line is
/// sent: `add <path>` does, `apply [max_chars]` may be sent as it is.
pub(crate) fn needs_value(entry: &Entry) -> bool {
    entry.group == Group::Argument && entry.argument_hint.as_deref().is_some_and(|hint| hint.starts_with('<'))
}

/// The rows the popup shows, and the first of them.
///
/// The selection stays on screen as it moves, and a list shorter than the popup
/// shows every row it has.
pub fn window(len: usize, selected: usize, rows: usize) -> (usize, usize) {
    let rows = rows.max(1);
    if len <= rows {
        return (0, len);
    }
    let selected = selected.min(len - 1);
    let first = (selected + 1).saturating_sub(rows);
    (first, rows)
}

/// The rows a popup of `rows` lines shows, the first of them, and whether its
/// last line counts the rows it cannot show.
///
/// A list longer than the popup gives one row to that count, so a reader can
/// tell a list of eight from a list of twenty-three.
pub fn popup_window(len: usize, selected: usize, rows: usize) -> (usize, usize, bool) {
    if len <= rows || rows < 2 {
        let (first, count) = window(len, selected, rows);
        return (first, count, false);
    }
    let (first, count) = window(len, selected, rows - 1);
    (first, count, true)
}

/// The last line of a popup too short for its list: how many rows sit below
/// the window and which row is chosen, as `↓ 15 more · 3/23`.
pub fn overflow_line(
    first: usize,
    count: usize,
    len: usize,
    selected: usize,
    width: usize,
    symbols: Symbols,
    theme: &Theme,
) -> Line<'static> {
    overflow_line_in(
        horon_agent_tool_types::Language::En,
        [first, count, len, selected],
        width,
        symbols,
        theme,
    )
}

/// [`overflow_line`] in `lang`; `window` is `[first, count, len, selected]`.
pub(crate) fn overflow_line_in(
    lang: horon_agent_tool_types::Language,
    window: [usize; 4],
    width: usize,
    symbols: Symbols,
    theme: &Theme,
) -> Line<'static> {
    let [first, count, len, selected] = window;
    let below = len.saturating_sub(first + count);
    let position = format!("{}/{len}", selected.min(len.saturating_sub(1)) + 1);
    let text = if below > 0 {
        let more = crate::i18n::screen(lang, crate::i18n::ScreenKey::PopupMore).replace("{n}", &below.to_string());
        format!("  {} {more} {} {position}", symbols.more_below, symbols.separator)
    } else {
        format!("  {position}")
    };
    let style = panel_face(theme).fg(theme.core.muted);
    let spans = vec![Span::styled(
        crate::look::truncate_text(&text, width, symbols.ellipsis).into_owned(),
        style,
    )];
    fit_row(spans, width, style)
}

/// The popup's one row when nothing matches: `text` in `muted`.
pub(crate) fn empty_line(text: &str, width: usize, symbols: Symbols, theme: &Theme) -> Line<'static> {
    let style = panel_face(theme).fg(theme.core.muted);
    let shown = crate::look::truncate_text(&format!("  {text}"), width, symbols.ellipsis).into_owned();
    fit_row(vec![Span::styled(shown, style)], width, style)
}

/// What a popup row is drawn with.
///
/// The matcher and the glyph preset travel together because both come from the
/// same draft and the same settings, and a row cannot underline the right
/// characters without the needle that ranked it.
#[derive(Debug, Clone, Copy)]
pub struct Look<'a> {
    /// The needle the rows were ranked for; the characters it matched in a name
    /// are underlined.
    pub needle: &'a str,
    /// The glyphs in force, so the marker follows the chosen preset.
    pub symbols: Symbols,
}

/// The face every popup row sits on: the surface colour where the terminal has
/// backgrounds, nothing where it has not.
fn panel_face(theme: &Theme) -> Style {
    if theme.depth.has_backgrounds() && theme.surface.surface != ratatui::style::Color::Reset {
        Style::default().bg(theme.surface.surface)
    } else {
        Style::default()
    }
}

/// `spans` padded with blanks in `fill` to exactly `width` columns.
fn fit_row(mut spans: Vec<Span<'static>>, width: usize, fill: Style) -> Line<'static> {
    let used = crate::look::spans_width(&spans);
    if used < width {
        spans.push(Span::styled(crate::wrap::padding(width - used).content, fill));
    }
    Line::from(spans)
}

/// The popup's rows as drawn: one line per command, `width` columns wide.
///
/// Every row sits on the surface face. A row is a blank column (the rail on the
/// chosen row), the name and the description against the right edge, which is
/// the first thing dropped when the row is narrow. The chosen row takes the
/// selection style and a bold name, so the row the keys act on is the one that
/// looks chosen, and the characters the needle matched in the name are
/// underlined on top of the row style.
pub fn popup_lines(
    entries: &[Entry],
    selected: usize,
    first: usize,
    count: usize,
    width: usize,
    look: Look<'_>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let start = first.min(entries.len());
    let end = start.saturating_add(count).min(entries.len());
    let face = panel_face(theme);
    entries[start..end]
        .iter()
        .enumerate()
        .map(|(offset, entry)| popup_row(entry, start + offset == selected, width, look, theme, face))
        .collect()
}

fn popup_row(entry: &Entry, chosen: bool, width: usize, look: Look<'_>, theme: &Theme, face: Style) -> Line<'static> {
    let symbols = look.symbols;
    let base = if chosen { theme.selected() } else { face };
    let (name_color, front) = match entry.group {
        Group::Path | Group::Argument => (theme.core.text, matches!(entry.group, Group::Path)),
        _ => (theme.core.accent, false),
    };
    let name = if chosen {
        base.fg(name_color).add_modifier(Modifier::BOLD)
    } else {
        base.fg(name_color)
    };
    let mark = name.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    // The rail column and the blank after it, which every row spends so the
    // names line up whether or not the row is chosen.
    let mut left = vec![
        if chosen {
            Span::styled(symbols.rail, base.fg(theme.core.accent))
        } else {
            Span::styled(" ", base)
        },
        Span::styled(" ", base),
    ];
    let lead = crate::look::spans_width(&left);
    let label = entry.label();
    // A command's label starts with `/` and the name the matcher saw follows
    // it; a path is drawn as the matcher saw it.
    let mut emphasise: Vec<usize> = Vec::new();
    if !look.needle.is_empty()
        && let Some(found) = crate::fuzzy::find(look.needle, entry.name.as_str())
    {
        let shift = usize::from(!matches!(entry.group, Group::Path | Group::Argument));
        emphasise.extend(found.positions.into_iter().map(|position| position + shift));
    }
    // One blank is kept after the row's last character.
    let budget = width.saturating_sub(lead + 1);
    left.extend(label_spans(
        &label,
        &emphasise,
        budget,
        front,
        [name, mark],
        symbols.ellipsis,
    ));
    let left_width = crate::look::spans_width(&left);
    let room = width.saturating_sub(left_width + 3);
    let mut right = Vec::new();
    if room >= 4 && !entry.description.is_empty() {
        let description = crate::look::truncate_text(&entry.description, room, symbols.ellipsis).into_owned();
        right.push(Span::styled(description, base.fg(theme.core.muted)));
        right.push(Span::styled(" ", base));
    }
    let row = crate::look::split_row(left, right, width, base, symbols.ellipsis);
    fit_row(row.spans, width, base)
}

/// `label` as spans of at most `budget` columns, the characters at the sorted
/// `marked` positions in the second style.
///
/// A label that is too wide ends in the ellipsis, or begins with it when
/// `front` is set: the tail of a path says more than its head. The marks follow
/// the characters that stay.
fn label_spans(
    label: &str,
    marked: &[usize],
    budget: usize,
    front: bool,
    styles: [Style; 2],
    ellipsis: &'static str,
) -> Vec<Span<'static>> {
    let chars: Vec<(char, usize)> = crate::columns::columns(label).collect();
    let total: usize = chars.iter().map(|(_, cells)| cells).sum();
    let mut from = 0;
    let mut to = chars.len();
    let cut = total > budget;
    if cut {
        let keep = budget.saturating_sub(ellipsis.width());
        let mut used = 0;
        if front {
            from = chars.len();
            while from > 0 && used + chars[from - 1].1 <= keep {
                from -= 1;
                used += chars[from].1;
            }
            // Nothing of a cluster that was cut stays.
            while from < chars.len() && chars[from].1 == 0 {
                from += 1;
            }
        } else {
            to = 0;
            while to < chars.len() && used + chars[to].1 <= keep {
                used += chars[to].1;
                to += 1;
            }
        }
    }
    let [plain, mark] = styles;
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(4);
    if cut && front {
        spans.push(Span::styled(ellipsis, plain));
    }
    let mut run = String::new();
    let mut run_marked = false;
    for (index, (character, _)) in chars.iter().enumerate().take(to).skip(from) {
        let is_marked = marked.binary_search(&index).is_ok();
        if !run.is_empty() && is_marked != run_marked {
            spans.push(Span::styled(
                std::mem::take(&mut run),
                if run_marked { mark } else { plain },
            ));
        }
        run_marked = is_marked;
        run.push(*character);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, if run_marked { mark } else { plain }));
    }
    if cut && !front {
        spans.push(Span::styled(ellipsis, plain));
    }
    spans
}

/// What an empty popup has nothing of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Empty {
    /// No command or skill matches.
    Commands,
    /// No file or folder matches.
    Files,
    /// No value of the command's argument matches.
    Values,
}

impl Empty {
    /// The row's words.
    pub(crate) fn text(self, lang: horon_agent_tool_types::Language) -> &'static str {
        use crate::i18n::{ScreenKey, screen};
        screen(
            lang,
            match self {
                Self::Commands => ScreenKey::PopupNoMatches,
                Self::Files => ScreenKey::PopupNoFiles,
                Self::Values => ScreenKey::PopupNoValues,
            },
        )
    }
}

/// The slash popup: the commands the draft offers, and the row chosen.
///
/// The matches are kept with the draft they were computed for, so a frame that
/// draws the popup costs nothing, and a key that reads the length cannot read
/// the list of another draft.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlashPopup {
    /// The draft the matches belong to.
    draft: String,
    /// Fingerprint of that draft, so a caller can skip rebuilding it.
    synced: Option<u64>,
    /// The token before the caret the matches belong to, when a skill address
    /// or a path mention opened the list rather than a command line.
    token: Option<crate::mentions::Token>,
    /// The command whose argument values the matches are, when the draft has a
    /// command name and a space rather than a bare name.
    argument: Option<String>,
    matches: Vec<Entry>,
    selected: usize,
    dismissed: bool,
}

impl SlashPopup {
    /// A popup with nothing to offer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bring the matches in line with the draft, if it changed.
    ///
    /// A new draft starts the selection over and brings back a popup `esc`
    /// closed: the dismissal belonged to the text that was there.
    pub fn sync(&mut self, registry: &Registry, draft: &str) {
        // The length is counted here, once per changed draft, never in the
        // per-frame check.
        let fingerprint = crate::input::fingerprint(draft.chars().count(), draft.chars());
        if self.token.is_none() && self.draft == draft {
            self.synced = Some(fingerprint);
            return;
        }
        self.token = None;
        self.argument = None;
        self.draft.clear();
        self.draft.push_str(draft);
        self.synced = Some(fingerprint);
        self.selected = 0;
        self.dismissed = false;
        self.matches = match prefix(draft) {
            Some(prefix) => named_first(popup_matches(&registry.entries(), prefix), prefix),
            None => Vec::new(),
        };
    }

    /// Offer the argument values `matches` of `command` for the draft.
    ///
    /// The selection starts on `start`, so a list of models opens on the one in
    /// force rather than on a change nobody asked for.
    pub(crate) fn sync_argument(&mut self, draft: &str, command: &str, matches: Vec<Entry>, start: usize) {
        let fingerprint = crate::input::fingerprint(draft.chars().count(), draft.chars());
        self.token = None;
        self.argument = Some(command.to_string());
        self.draft.clear();
        self.draft.push_str(draft);
        self.synced = Some(fingerprint);
        self.selected = start.min(matches.len().saturating_sub(1));
        self.dismissed = false;
        self.matches = matches;
    }

    /// The command whose argument values are on offer, if any.
    pub(crate) fn argument_command(&self) -> Option<&str> {
        self.argument.as_deref()
    }

    /// Forget what the matches were computed from, so the next sync rebuilds
    /// them: an answer the list was waiting for has arrived.
    pub(crate) fn invalidate(&mut self) {
        self.synced = None;
        self.draft.clear();
    }

    /// Offer `matches` for the token before the caret.
    ///
    /// The draft fingerprint does not describe a token in the middle of the
    /// draft, so it is dropped: the next draft that opens no token is read
    /// again rather than taken for the one before.
    pub(crate) fn sync_token(&mut self, token: crate::mentions::Token, matches: Vec<Entry>) {
        self.draft.clear();
        self.synced = None;
        self.argument = None;
        self.token = Some(token);
        self.matches = matches;
        self.selected = 0;
        self.dismissed = false;
    }

    /// The token the matches belong to, when a token opened the list.
    pub(crate) fn token(&self) -> Option<&crate::mentions::Token> {
        self.token.as_ref()
    }

    /// Whether the matches already belong to the draft with this fingerprint.
    ///
    /// The caller reads it before building the draft: a key that changed
    /// nothing used to build the whole message a second time to find out.
    pub fn is_synced(&self, fingerprint: u64) -> bool {
        self.synced == Some(fingerprint)
    }

    /// Bring the popup in line with a draft that cannot open it.
    ///
    /// A message being written, or a line holding more than one, is not a
    /// command: the list closes without the draft being built to prove it.
    pub fn clear_for(&mut self, fingerprint: u64) {
        self.synced = Some(fingerprint);
        if self.matches.is_empty() && self.draft.is_empty() && self.token.is_none() {
            return;
        }
        self.token = None;
        self.argument = None;
        self.draft.clear();
        self.matches.clear();
        self.selected = 0;
        self.dismissed = false;
    }

    /// Whether the popup is on screen.
    pub fn is_open(&self) -> bool {
        !self.matches.is_empty() && !self.dismissed
    }

    /// What the popup says when the draft asks for a list and nothing matches:
    /// the one row that tells the reader the list is empty rather than that
    /// there is no list. `None` while rows are on offer, after `esc` closed it,
    /// and for a draft that asks for no list.
    pub(crate) fn empty(&self) -> Option<Empty> {
        if !self.matches.is_empty() || self.dismissed {
            return None;
        }
        match (&self.token, &self.argument) {
            (Some(token), _) => Some(match token.kind {
                crate::mentions::Kind::Path => Empty::Files,
                crate::mentions::Kind::Skill => Empty::Commands,
            }),
            (None, Some(_)) => Some(Empty::Values),
            // A slash further on makes it a path, which is sent as it is.
            (None, None) => prefix(&self.draft)
                .filter(|name| !name.contains('/'))
                .map(|_| Empty::Commands),
        }
    }

    /// Close the popup without touching the draft.
    ///
    /// Used where something else takes the keys, and by `esc`. The next edit
    /// brings it back.
    pub fn dismiss(&mut self) {
        self.dismissed = true;
    }

    /// Every command the draft offers, whether or not it is on screen.
    pub fn matches(&self) -> &[Entry] {
        &self.matches
    }

    /// How many commands the draft offers.
    pub fn len(&self) -> usize {
        self.matches.len()
    }

    /// Whether the draft offers nothing.
    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    /// The row the keys move.
    pub fn selected(&self) -> usize {
        self.matches.get(self.selected).map_or(0, |_| self.selected)
    }

    /// Move the selection, stopping at both ends.
    pub fn move_by(&mut self, delta: isize) {
        if self.matches.is_empty() {
            return;
        }
        let last = self.matches.len() - 1;
        self.selected = if delta < 0 {
            self.selected.saturating_sub(delta.unsigned_abs())
        } else {
            self.selected.saturating_add(delta as usize).min(last)
        };
    }

    /// The name `editor.complete` fills in.
    pub fn selected_name(&self) -> Option<&str> {
        self.matches.get(self.selected).map(|entry| entry.name.as_str())
    }

    /// The chosen row.
    pub(crate) fn selected_entry(&self) -> Option<&Entry> {
        self.matches.get(self.selected)
    }

    /// Whether `enter` takes the chosen row instead of sending the draft.
    ///
    /// An argument word that needs a value after it is taken so the caret
    /// waits for that value; a word whose value may be left out is sent like
    /// any other. Elsewhere, a skill address in the middle of the draft
    /// included, `enter` takes a row the draft has not spelled out yet and
    /// sends a draft that already names the chosen row: a send moves every
    /// skill address to the start of the line, where the resolver reads it.
    pub fn enter_takes_row(&self) -> bool {
        let Some(entry) = self.selected_entry() else {
            return false;
        };
        let name = entry.name.as_str();
        match &self.token {
            None if needs_value(entry) => true,
            _ => Some(name) != self.needle(),
        }
    }

    /// The needle the matches were ranked for, when the draft asks for a list.
    ///
    /// The rows are drawn from it: the characters it matched are the ones the
    /// frame underlines.
    pub fn needle(&self) -> Option<&str> {
        match &self.token {
            Some(token) => Some(token.query.as_str()),
            None if self.argument.is_some() => argument(&self.draft).map(|(_, typed)| typed),
            None => prefix(&self.draft),
        }
    }

    /// The rows the popup may show: the first one, and how many.
    pub fn visible(&self) -> (usize, usize) {
        let (first, count, _) = popup_window(self.matches.len(), self.selected, POPUP_ROWS);
        (first, count)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::Modifier;
    use unicode_width::UnicodeWidthStr;

    use super::*;
    use crate::theme::SymbolPreset;

    fn entry(name: &str, description: &str, group: Group) -> Entry {
        Entry {
            name: name.to_string(),
            argument_hint: None,
            description: description.to_string(),
            group,
            shadowed: false,
        }
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn look(needle: &str) -> Look<'_> {
        Look {
            needle,
            symbols: SymbolPreset::Unicode.symbols(),
        }
    }

    #[test]
    fn the_chosen_popup_row_carries_the_rail_and_every_row_is_as_wide_as_the_pane() {
        let theme = Theme::default();
        let entries = [
            entry("model", "pick the model", Group::Builtin),
            entry("help", "list the commands", Group::Builtin),
        ];
        let lines = popup_lines(&entries, 1, 0, 2, 40, look(""), &theme);
        assert!(text(&lines[0]).starts_with("  /model"), "{:?}", text(&lines[0]));
        assert!(text(&lines[1]).starts_with("▌ /help"), "{:?}", text(&lines[1]));
        for line in &lines {
            assert_eq!(UnicodeWidthStr::width(text(line).as_str()), 40);
        }
        // The description sits against the right edge.
        assert!(
            text(&lines[0]).trim_end().ends_with("pick the model"),
            "{:?}",
            text(&lines[0])
        );
    }

    #[test]
    fn the_letters_a_needle_matched_are_underlined() {
        let theme = Theme::default();
        let entries = [entry("model", "", Group::Builtin)];
        let lines = popup_lines(&entries, 0, 0, 1, 30, look("md"), &theme);
        let underlined: String = lines[0]
            .spans
            .iter()
            .filter(|span| span.style.add_modifier.contains(Modifier::UNDERLINED))
            .map(|span| span.content.as_ref())
            .collect();
        assert!(underlined.contains('m') && underlined.contains('d'), "{underlined:?}");
        assert!(!underlined.contains('o'), "{underlined:?}");
    }

    #[test]
    fn a_long_path_loses_its_head_not_its_tail() {
        let theme = Theme::default();
        let path = "crates/tui/src/some/very/deep/folder/file.rs";
        let entries = [entry(path, "file", Group::Path)];
        let lines = popup_lines(&entries, 0, 0, 1, 24, look(""), &theme);
        let shown = text(&lines[0]);
        assert!(shown.contains("…"), "{shown:?}");
        assert!(shown.contains("file.rs"), "{shown:?}");
        assert!(!shown.contains("crates/"), "{shown:?}");
        assert_eq!(UnicodeWidthStr::width(shown.as_str()), 24);
    }

    #[test]
    fn a_popup_too_short_for_its_list_counts_what_is_below() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let line = overflow_line(0, 7, 23, 2, 40, symbols, &theme);
        assert_eq!(text(&line).trim_end(), "  ↓ 16 more · 3/23");
        let ascii = overflow_line(0, 7, 23, 2, 40, SymbolPreset::Ascii.symbols(), &theme);
        assert_eq!(text(&ascii).trim_end(), "  v 16 more | 3/23");
    }

    #[test]
    fn an_unmatched_slash_draft_is_empty_and_a_dismissed_one_is_not() {
        let registry = Registry::default();
        let mut popup = SlashPopup::new();
        popup.sync(&registry, "/zzzzqq");
        assert_eq!(popup.empty(), Some(Empty::Commands));
        popup.dismiss();
        assert_eq!(popup.empty(), None);
        popup.sync(&registry, "plain message");
        assert_eq!(popup.empty(), None);
    }
}
