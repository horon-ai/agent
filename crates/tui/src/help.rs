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
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::commands::{Entry, Group, Registry};
use crate::keys::{ACTIONS, Bindings, ids};
use crate::theme::{Symbols, Theme};

/// Program usage, printed by `--help` and after an argument error.
pub const USAGE: &str = "\
horon-tui - terminal client for the horon-agent harness

Usage: horon-tui [--socket <path>] [--session <id>] [--cwd <dir>]
                 [--add-dir <dir>]... [--config <file>]... [--gallery[=<scene>]]
                 [--plan] [--goal <objective> --goal-budget <tokens>]
                 [--motion <full|reduced|static>]
                 [--spinner-interval <ms>] [--max-fps <n>]
                 [--hide-thinking] [--no-title]

Options:
  --socket <path>           Harness API socket to connect to (default: the
                            resolved harness socket for this user)
  --session <id>            Attach to an existing session instead of creating one
  --plan                    Start a newly created session in read-only plan mode
  --goal <objective>        Attach a goal when creating a new session
  --goal-budget <tokens>    Set the new goal's token ceiling
  --cwd <dir>               Working directory for a newly created session
  --add-dir <dir>           Extra workspace directory for the session; must
                            exist, and repeats add several (repeatable)
  --config <file>           Extra settings file, read after the global and
                            project files and before the environment
                            (repeatable)
  --gallery[=<scene>]       Draw the built-in fixtures through the renderer and
                            leave; no socket is opened and no session is read.
                            Scenes: conversation, tools, error, prompt,
                            unicode (default: conversation)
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
  Enter          send the typed message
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
  +/- change the speed, home/end jump to the start or the end, and esc
  stops it.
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
  /replay [path] play a recording, or the newest one (stop)
  /resume [id]   replay a stored session, or pick one from the list
  /settings      open the settings screen, generated from the registry
  /side [question]
                 ask a separate read-only session a question
  /skills        list the skills the harness reports, and put one in the
                 draft
  /stats         show the attached session's recorded token usage
  /swarm         list this session's swarm children and parent, and attach to one
  /switch [id]   move to another stored session, or pick one from the list
  /tools         browse the current session's enabled tools
  /unpin [id]    take a session out of the pinned group
  /update        install the newest release; running turns finish first
  /voice [consent|forget|stop|cancel|say <text>|read|status]
                 on-device speech: consent to capture, dictate into the
                 draft (not sent), or speak text locally
  //text         send the literal message /text

Local shell (runs in this terminal, in the client's working directory; never
sent to the model, the session or the daemon):
  !command       run command and keep its output in the transcript
  !!command      run command without keeping the command or its output
                 (exit status is still shown); a command is stopped after 10s
";

/// Rows the popup may show at once.
///
/// A full list of commands would cover the conversation it is being typed
/// over; eight rows is one screenful of choices next to the draft.
pub const POPUP_ROWS: usize = 8;

/// Spaces between the two columns of a listing.
const GAP: usize = 2;

/// What `/help` says when no command file was found.
const NO_COMMAND_FILES: &str = "no command files; add .horon/commands/<name>.md to a project or \
     $HORON_HOME/commands/<name>.md for every project";

/// The action ids the interface answers to, with the line that explains each.
///
/// The rows are generated from [`ACTIONS`] in its own order, so this table only
/// adds the words; an action missing here still gets a row, without a
/// description.
const ACTION_DESCRIPTIONS: &[(&str, &str)] = &[
    (ids::APP_SUBMIT, "send the typed message"),
    (
        ids::APP_CANCEL,
        "cancel the running turn, or leave when nothing is running",
    ),
    (
        ids::APP_INTERRUPT,
        "interrupt the running turn, or send queued messages into it",
    ),
    (ids::APP_RETRY_TURN, "continue the last failed turn"),
    (
        ids::APP_QUIT,
        "leave; ctrl+d deletes at the cursor while the draft has text",
    ),
    (ids::APP_SCROLL_PAGE_UP, "hold the transcript one page higher"),
    (
        ids::APP_SCROLL_PAGE_DOWN,
        "move the transcript one page back towards the end",
    ),
    (ids::APP_SCROLL_UP, "hold the transcript one row higher"),
    (ids::APP_SCROLL_DOWN, "move the transcript one row back towards the end"),
    (ids::APP_SCROLL_TOP, "jump to the first message of the session"),
    (ids::APP_SCROLL_BOTTOM, "follow the end of the conversation again"),
    (
        ids::APP_EXPAND_TOOL,
        "show the whole output of the selected cut tool call, or hide it again",
    ),
    (
        ids::APP_TOGGLE_TOOL_ACTIVITY,
        "hide or show the record of finished tool calls",
    ),
    (
        ids::APP_CYCLE_EFFORT,
        "step to the next reasoning effort, wrapping at the last one",
    ),
    (ids::APP_PICK_MODEL, "pick the model this session uses"),
    (ids::APP_COPY_DRAFT, "copy the draft to the terminal clipboard"),
    (
        ids::APP_COPY_LINE,
        "copy the line under the cursor to the terminal clipboard",
    ),
    (ids::APP_COPY_LAST, "copy the last answer to the terminal clipboard"),
    (
        ids::APP_COPY_CODE,
        "copy the newest code block to the terminal clipboard",
    ),
    (
        ids::APP_CYCLE_MODEL,
        "switch to the next model in models.shortlist, wrapping at the last one",
    ),
    (
        ids::APP_CYCLE_MODEL_BACK,
        "switch to the previous model in models.shortlist, wrapping at the first one",
    ),
    (
        ids::APP_REPAINT,
        "paint the whole screen again, keeping the draft, the selection and the view",
    ),
    (
        ids::APP_TOGGLE_THINKING,
        "show or hide the model's reasoning for this session",
    ),
    (
        ids::APP_PLAN_MODE,
        "put this session in read-only plan mode, like /plan on",
    ),
    (ids::APP_VOICE, "start or finish on-device voice input"),
    (
        ids::APP_LIVE_VOICE,
        "toggle opt-in real-time live voice mode or capture",
    ),
    (ids::EDITOR_BACKSPACE, "delete the character before the cursor"),
    (ids::EDITOR_DELETE, "delete the character at the cursor"),
    (ids::EDITOR_LEFT, "move the cursor one character left"),
    (ids::EDITOR_RIGHT, "move the cursor one character right"),
    (ids::EDITOR_HOME, "move the cursor to the start of its line"),
    (ids::EDITOR_END, "move the cursor to the end of its line"),
    (ids::EDITOR_WORD_LEFT, "move to the start of the word before the cursor"),
    (ids::EDITOR_WORD_RIGHT, "move past the word after the cursor"),
    (
        ids::EDITOR_HISTORY_PREV,
        "step back through earlier drafts, then into the lines of the draft",
    ),
    (
        ids::EDITOR_HISTORY_NEXT,
        "step forward again, back to the draft being typed",
    ),
    (ids::EDITOR_NEWLINE, "start a new line without sending the draft"),
    (
        ids::EDITOR_KILL_TO_START,
        "delete from the start of the line to the cursor",
    ),
    (ids::EDITOR_KILL_TO_END, "delete from the cursor to the end of the line"),
    (ids::EDITOR_DELETE_WORD, "delete the word before the cursor"),
    (
        ids::EDITOR_COMPLETE,
        "fill the popup's selected command, complete the prefix, or fill a workspace path",
    ),
    (
        ids::EDITOR_PASTE_IMAGE,
        "attach the image on the clipboard to the draft",
    ),
    (
        ids::EDITOR_ACCEPT_SUGGESTION,
        "fill the draft with the local suggestion shown after the caret",
    ),
    (ids::EDITOR_HISTORY_SEARCH, "search the drafts sent before this one"),
    (
        ids::EDITOR_EXTERNAL,
        "edit the draft in $VISUAL or $EDITOR, then load the saved text",
    ),
    (ids::PROMPT_ALLOW, "approve the parked tool call once"),
    (
        ids::PROMPT_ALLOW_ALWAYS,
        "approve this call and every later call like it",
    ),
    (ids::PROMPT_DENY, "deny the parked tool call"),
    (ids::PROMPT_DISMISS, "deny the parked call; a question stays open"),
    (ids::PROMPT_CONFIRM, "confirm a multi-choice question"),
];

/// The line that explains one built-in UI command.
pub(crate) fn local_description(name: &str) -> &'static str {
    match name {
        "archived" => "list archived sessions in this directory; Enter restores one",
        "artifact" => "open a retained artifact of this session by id in $VISUAL or $EDITOR, as a private copy",
        "clear" => "clear only the transcript pane",
        "clear-context" => "start fresh model context and keep the saved conversation",
        "commit" => "review the staged set and commit exactly it after a second line; never pushes",
        "compact" => "summarize older model context and keep the saved conversation",
        "copy" => "copy a recent answer or code block to the terminal clipboard, or list them",
        "diff" => "show the staged and unstaged changes in the session's workspace",
        "effort" => "set the reasoning effort, or pick one from the ladder",
        "exit" => "leave, the same as /quit",
        "export" => "write this session's transcript as a standalone offline HTML report (/export <path>)",
        "fork" => "start a separate session from a saved history point",
        "help" => "list the commands and the keys in force",
        "jobs" => "list the background work this session is running, and cancel a terminal",
        "stats" => "show the attached session's recorded token usage",
        "session" => {
            "show this session's id, title, folder, model, messages and tokens; /session delete removes it and starts a new one"
        }
        "keys" => "list the keys in force and what each does",
        "links" => "list the http(s) links in recent answers and open one",
        "live" => "opt-in real-time voice session adapter (consent, start, talk, end, stop, reconnect, leave, status)",
        "mcp" => "list trusted MCP servers or connect to one with /mcp probe <server>",
        "model" => "pick a model, or switch with /model <name>",
        "new" => "start a new session in this directory",
        "note" => "note, list or remove a local note on a transcript message",
        "pin" => "keep a session at the top of the list, or pin the attached one",
        "unpin" => "take a session out of the pinned group",
        "update" => "install the newest release; the server reloads once no turn runs and this client reconnects",
        "queue" => "edit, remove or reorder the messages waiting for the turn to end",
        "todo" => "show every todo in the session and mark one done, open or cancelled",
        "quit" => "leave",
        "record" => "record the conversation to a local file, or stop (stop, status)",
        "rename" => "save a title for the current session",
        "replay" => "play a recorded conversation (path, stop), or the newest one",
        "resume" => "replay a stored session, or pick one from the list",
        "retry" => "continue the last failed turn of this session, keeping its one prompt",
        "settings" => "open the settings screen",
        "side" => {
            "ask a read-only side session about this conversation (also /btw; --at <id> forks before a stored message), then esc back"
        }
        "skills" => "list the skills the harness reports, and put one in the draft",
        "swarm" => "list this session's swarm children and the parent it returns to, and attach to one",
        "switch" => "switch the model, or pick one from the list (same as /model)",
        "tools" => "browse the current session's enabled tools without running them",
        "voice" => "on-device speech input and playback (consent, stop, cancel, say, read, status)",
        _ => "",
    }
}

/// The line shown when a typed name matches no command.
///
/// `/help` and the resolver share it, so a name that runs nothing reads the
/// same whether it was typed as a command or asked about.
pub(crate) fn unknown(name: &str) -> String {
    format!("unknown command `/{name}`; /help lists the commands")
}

/// `/help <command>`: one command's label, description and group.
///
/// `name` carries no leading slash; the caller strips it so a `/model` typed
/// after `/help` reads the same as `model`. A name nothing answers to gives
/// `None`, which the caller shows as [`unknown`] rather than as an empty help
/// block that would look like success.
pub(crate) fn detail(entries: &[Entry], name: &str) -> Option<String> {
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
    let mut lines = vec![description, format!("group: {}", header(entry.group))];
    let shadowed = entries.iter().any(|other| other.name == name && other.shadowed);
    if shadowed {
        lines.push(format!(
            "a command file named `{name}` is shadowed: the built-in runs, not the file"
        ));
    }
    Some(lines.join("\n"))
}

/// The line that explains one harness command.
///
/// The names come out of serde from `RuntimeCommand`, so a name this table does
/// not know still lists: it simply shows without a description.
pub(crate) fn harness_description(name: &str) -> &'static str {
    match name {
        "advisor" => "show the session advisor, or turn it on or off with /advisor on|off",
        "agents" => "list the agent models, and switch one for this session or every session",
        "auth" => "show the login status and the provider profiles",
        "autojudge" => "turn the automatic judge on or off",
        "autoreview" => "turn the automatic review on or off",
        "context" => "show what is filling the context window",
        "dirs" => "list the session's extra workspace directories, or add and remove one",
        "continue" => "resume every paused session",
        "fast" => "switch the provider's fast (priority) service tier",
        "goal" => "attach a goal with /goal <token-budget> <objective>",
        "info" => "show the session, provider and usage details",
        "initiatives" => "list the open initiatives",
        "judge" => "spawn a judge that checks the work against the request",
        "logout" => "drop the stored provider credentials",
        "memory" => "show the memory status; `memory extract` schedules an extraction",
        "modelpreset" => "list, preview or apply a named set of model choices",
        "trim" => "preview or apply a request-only trim of old tool results",
        "overnight" => "run the overnight work queue",
        "plan" => "enter or leave plan mode",
        "observations" => "show, enable, disable or clear work and hook notes for this session",
        "productivity" => "generate the productivity report",
        "refresh_model_list" => "re-read the provider's model catalog",
        "resources" => "show the CPU and memory share of each process this session's tools started",
        "remote" => "show or change the remote access settings",
        "resume_all" => "resume every paused session",
        "review" => "spawn a review of the working tree changes",
        "server_reload" => "upgrade the server in place, keeping its state",
        "subagent" => "spawn a subagent with the task given after the command",
        "subagent_model" => "show or set the model subagents run on",
        "swarm" => "show the swarm and its members",
        "transport" => "show or set the provider transport",
        _ => "",
    }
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
    let commands = command_rows(entries);
    let width = column(&commands);
    let mut lines: Vec<String> = Vec::with_capacity(commands.len() + 3);
    let has_files = entries.iter().any(|entry| entry.group == Group::File);
    let mut group = None;
    for (entry, row) in entries.iter().zip(commands.iter()) {
        if group != Some(entry.group) {
            // The notice about command files stands where the file section
            // would be, so a skills section after it still reads as its own.
            if !has_files && entry.group == Group::Skill {
                lines.push(NO_COMMAND_FILES.to_string());
            }
            group = Some(entry.group);
            lines.push(format!("{}:", header(entry.group)));
        }
        let mut line = aligned(row, width);
        if entry.shadowed {
            line.push_str("  (shadowed by the built-in)");
        }
        lines.push(line);
    }
    let has_skills = entries.iter().any(|entry| entry.group == Group::Skill);
    if !has_files && !has_skills {
        lines.push(NO_COMMAND_FILES.to_string());
    }
    let keys = key_text(bindings);
    lines.push(keys);
    lines.join("\n")
}

/// `/keys`: the header and rows of the listing's key section, and nothing else.
///
/// The action ids are the map's own names, not what a user types, so the
/// listing shows the keys in force and the words for what each does; an action
/// nobody bound still gets a row, marked unbound.
pub(crate) fn key_text(bindings: &Bindings) -> String {
    let rows = key_rows(bindings);
    let width = column(&rows);
    let mut lines: Vec<String> = Vec::with_capacity(rows.len() + 1);
    lines.push("keys:".to_string());
    lines.extend(rows.iter().map(|row| aligned(row, width)));
    lines.join("\n")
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
                left.push_str("(unbound)");
            }
            Row {
                left,
                right: description_for(spec.id),
            }
        })
        .collect()
}

/// The words for one action id.
fn description_for(id: &str) -> String {
    match ACTION_DESCRIPTIONS.iter().find(|(action, _)| *action == id) {
        Some((_, text)) => (*text).to_string(),
        None => String::new(),
    }
}

/// The heading of one group of commands.
fn header(group: Group) -> &'static str {
    match group {
        Group::Builtin => "built-in commands",
        Group::Harness => "harness commands",
        Group::File => "command files",
        Group::Skill => "skills",
        Group::Path => "paths",
        Group::Argument => "arguments",
    }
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

/// The argument values of `options` a typed word still spells, best first.
///
/// An empty word keeps the options in the order given, and the option the word
/// names exactly goes first, so `enter` on a finished word sends it.
pub fn argument_matches(options: Vec<Entry>, typed: &str) -> Vec<Entry> {
    let mut found: Vec<(i32, Entry)> = options
        .into_iter()
        .filter_map(|entry| {
            let hit = crate::fuzzy::find(typed, &entry.name)?;
            Some((hit.score, entry))
        })
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    named_first(found.into_iter().map(|(_, entry)| entry).collect(), typed)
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
fn named_first(mut matches: Vec<Entry>, needle: &str) -> Vec<Entry> {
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
    let below = len.saturating_sub(first + count);
    let position = format!("{}/{len}", selected.min(len.saturating_sub(1)) + 1);
    let text = if below > 0 {
        format!("  {} {below} more · {position}", symbols.more_below)
    } else {
        format!("  {position}")
    };
    let style = Style::default().fg(theme.core.muted);
    Line::from(marked_fit(&text, &[], width, style, style))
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

/// Static spaces for popup column and right-edge padding without heap allocation.
const POPUP_SPACES: &str = "                                                                                                                                ";

/// The popup's rows as drawn: one line per command, cut to `width` cells.
///
/// Each line is padded to the full width so the row clears whatever the frame
/// left behind it. The chosen row starts with the prompt's marker, so the row
/// the keys act on is the one that looks chosen, and the characters the needle
/// matched in the name are underlined on top of the row style.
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
    let visible = &entries[start..end];
    let labels: Vec<String> = visible.iter().map(Entry::label).collect();
    let label_width = labels
        .iter()
        .map(|label| UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0);
    // The marker and the space after it, which every row spends so the names
    // line up whether or not the row is chosen.
    let lead = usize::from(look.symbols.prompt_marker_width()) + 1;
    let mut emphasise: Vec<usize> = Vec::new();
    visible
        .iter()
        .enumerate()
        .map(|(offset, entry)| {
            let chosen = start + offset == selected;
            let gap = label_width.saturating_sub(UnicodeWidthStr::width(labels[offset].as_str())) + GAP;
            let mut body = String::with_capacity(lead + labels[offset].len() + gap + entry.description.len());
            if chosen {
                // A value row is not the prompt: its marker differs from the
                // input line's so the two never read alike.
                body.push_str(if entry.group == Group::Argument {
                    look.symbols.value_marker
                } else {
                    look.symbols.prompt_marker
                });
            } else {
                for _ in 0..lead - 1 {
                    body.push(' ');
                }
            }
            body.push(' ');
            body.push_str(&labels[offset]);
            for _ in 0..gap {
                body.push(' ');
            }
            body.push_str(&entry.description);
            // A command's label starts with `/` and the name the matcher saw
            // follows it; a path is drawn as the matcher saw it.
            emphasise.clear();
            if !look.needle.is_empty()
                && let Some(found) = crate::fuzzy::find(look.needle, entry.name.as_str())
            {
                let shift = lead + usize::from(!matches!(entry.group, Group::Path | Group::Argument));
                emphasise.extend(found.positions.into_iter().map(|position| position + shift));
            }
            let style = if chosen {
                Style::default()
                    .fg(theme.prompt.prompt_border)
                    .bg(theme.prompt.selected_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.prompt.prompt_text)
            };
            let mark = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            Line::from(marked_fit(&body, &emphasise, width, style, mark))
        })
        .collect()
}

/// `text` cut or padded to exactly `width` cells, with `emphasised` underlined.
///
/// A character that would cross the edge starts no row: the cell stays a space,
/// so a wide glyph is never split in half. Runs of like characters share one
/// span, so a row without an emphasis stays a single span.
fn marked_fit(text: &str, emphasised: &[usize], width: usize, style: Style, mark: Style) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(4);
    let mut run = String::new();
    let mut run_marked = false;
    let mut used = 0;
    for (index, character) in text.chars().enumerate() {
        let cell = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + cell > width {
            break;
        }
        used += cell;
        let marked = !emphasised.is_empty() && emphasised.binary_search(&index).is_ok();
        if !run.is_empty() && marked != run_marked {
            spans.push(Span::styled(
                std::mem::take(&mut run),
                if run_marked { mark } else { style },
            ));
        }
        run_marked = marked;
        run.push(character);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, if run_marked { mark } else { style }));
    }
    if used < width {
        let pad = width - used;
        if pad <= POPUP_SPACES.len() {
            spans.push(Span::styled(&POPUP_SPACES[..pad], style));
        } else {
            spans.push(Span::styled(" ".repeat(pad), style));
        }
    }
    spans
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
    /// A skill address in the middle of the draft is not a line the resolver
    /// reads, so `enter` always makes it a block, and an argument word that
    /// needs a value after it is taken so the caret waits for that value; a
    /// word whose value may be left out is sent like any other. Elsewhere
    /// `enter` takes a row the draft has not spelled out yet, and sends a draft
    /// that already names the chosen row.
    pub fn enter_takes_row(&self) -> bool {
        let Some(entry) = self.selected_entry() else {
            return false;
        };
        let name = entry.name.as_str();
        match &self.token {
            Some(token) if token.kind == crate::mentions::Kind::Skill => true,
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
