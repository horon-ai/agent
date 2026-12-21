//! The fixtures behind the gallery's scenes.
//!
//! Each scene is a function that writes one element into an otherwise empty
//! [`App`], in every state the design lists for it. The harness-facing pieces
//! (the viewer, the scene list, the glyph and colour selection) live in the
//! parent module.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::RuntimeCommand;
use horon_agent_sdk::api::{ApiEvent, TurnStopReason};
use horon_agent_tool_types::{AskOption, AskQuestion};
use serde_json::json;

use crate::app::{App, Message};
use crate::context::ContextReport;
use crate::overlays::info::InfoOverlay;
use crate::overlays::picker::{Kind, Picker, Row};
use crate::overlays::settings::SettingsOverlay;
use crate::overlays::side::SideOverlay;
use crate::prompts::Prompt;
use crate::statusline::{SegmentId, TokenTotals, UsageTotals};
use crate::transcript::Decision;

/// The session id every event of a fixture carries.
const SESSION: &str = "gallery";

// ---------------------------------------------------------------------------
// Helpers the fixtures share.
// ---------------------------------------------------------------------------

/// A finished call as stored history holds it: arguments, output and outcome
/// known, and a duration of zero, so its elapsed time is the same on every run.
fn replay(app: &mut App, id: &str, name: &str, input: serde_json::Value, output: Option<&str>, error: Option<&str>) {
    app.transcript
        .push_replayed_tool(id.to_string(), name, &input.to_string(), output, error);
}

/// A call that streamed its arguments and the harness started to execute.
fn running(app: &mut App, id: &str, name: &str, input: &serde_json::Value) {
    app.transcript.tool_start(id, name);
    app.transcript.tool_input(id, &input.to_string());
    app.transcript.tool_exec(id);
}

/// The sentence the approval gate refuses a call with; the request id in it is
/// what pairs the parked prompt with the call's line.
fn refusal(name: &str, request: &str) -> String {
    format!(
        "{name} needs approval before it runs. Request {request} is queued; answer it through the approval surface. Nothing was executed."
    )
}

/// A call the approval gate refused, parked as waiting for `request`.
fn gated(app: &mut App, id: &str, name: &str, input: &serde_json::Value, request: &str) {
    running(app, id, name, input);
    app.transcript.tool_done(id, name, None, Some(&refusal(name, request)));
    app.transcript.park_request(request);
}

/// A shell call's arguments.
fn command(text: &str) -> serde_json::Value {
    json!({ "command": text })
}

/// The harness stopped the turn.
fn stop(app: &mut App, reason: TurnStopReason, message: &str) {
    app.apply_event(&ApiEvent::TurnStopped {
        session_id: SESSION.to_string(),
        reason,
        message: message.to_string(),
        provider_stop_reason: None,
    });
}

/// The turn is running: a message sent, the status line says it is generating.
fn busy(app: &mut App) {
    app.pending_turn = true;
    app.session_status = Some("generating".to_string());
}

/// An approval prompt for `request`, the call it covers already on screen.
fn approval_prompt(request: &str, action: &str) -> Prompt {
    Prompt::approval(request.to_string(), action.to_string())
}

/// A numbered listing, for outputs that run longer than the preview.
fn listing(prefix: &str, lines: usize) -> String {
    (1..=lines)
        .map(|n| {
            format!(
                "{prefix}{n:02}.rs:{}: pub fn handler_{n}(request: &Request) -> Reply",
                n * 7
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

// ---------------------------------------------------------------------------
// Start screen and conversation.
// ---------------------------------------------------------------------------

/// The empty conversation: the start screen.
pub(super) fn welcome(_app: &mut App) {}

/// A question, a published thought, a markdown answer and the turn's footer.
pub(super) fn conversation(app: &mut App) {
    app.transcript.set_turn_usage(true);
    app.transcript.begin_turn();
    app.transcript
        .push_user("Why does the transcript pane wrap before it trims?");
    app.transcript
        .reasoning_delta("The pane keeps the newest rows, so it has to know how many rows a block takes first.");
    app.transcript.reasoning_done();
    app.transcript.push_assistant(
        "## Wrapping is measurement\n\
         \n\
         The pane walks the conversation from the newest item and wraps each\n\
         block against the pane width: one logical line can occupy more rows\n\
         than the pane has.\n\
         \n\
         - a held view skips whole blocks by their measured height\n\
         - the block at the edge is wrapped again for the rows it shows\n\
         \n\
         ```rust\n\
         let source = block_source(block, &look, None, index == 0);\n\
         ```\n",
    );
    app.apply_event(&ApiEvent::TokenUsage {
        session_id: SESSION.to_string(),
        input: 120,
        output: 310,
        cache_read_input: Some(28_000),
        cache_creation_input: None,
    });
    app.transcript.end_turn();
}

/// An answer still arriving, cut off inside an open code fence.
pub(super) fn streaming(app: &mut App) {
    busy(app);
    app.transcript
        .push_user("show me how the pane measures a block, then the call site");
    app.transcript.text_delta(
        None,
        "## Measuring a block\n\nThe pane asks each block for its height first:\n\n\
         1. wrap the text against the width\n2. count the rows it takes\n3. keep the count for the next frame\n\n\
         ```rust\nfn measure(block: &Block, width: u16) -> usize {\n    let rows = wrap(block.text(), width);\n    rows.le",
    );
}

/// A finished thought, an answer and a second thought still being written.
pub(super) fn thinking(app: &mut App) {
    busy(app);
    app.transcript
        .push_user("why does the held view jump when output arrives below it?");
    app.transcript.reasoning_delta(
        "The offset counts rows from the end of the content, so output below the view moves it.\n\
         The fresh flag is only set while the offset is above zero.",
    );
    app.transcript.reasoning_done();
    app.transcript
        .push_assistant("The offset is measured from the end, so it has to move by the growth.");
    app.transcript
        .push_user("and when a block above the view changes height?");
    app.transcript.reasoning_delta(
        "That moves the content without changing the rows the view shows, so the view should not move.\n\
         Checking whether the anchor flag covers it",
    );
}

/// Every markdown construct the answer draws.
pub(super) fn markdown(app: &mut App) {
    app.transcript.push_user("give me one of every markdown shape");
    app.transcript.push_assistant(
        r#"# Heading one
## Heading two
### Heading three

A paragraph with **bold**, *italic*, ~~strike~~, `inline code`, a [named link](https://example.com/docs/markdown) and a bare link <https://example.com>.

- bullet one
- bullet two with a long line that has to wrap against the pane width and keep its hanging indent
  - nested bullet
    - nested twice

1. ordered one
2. ordered two
   1. nested ordered

- [ ] an open task
- [x] a finished task

> A block quote that
> spans two lines.

---

Closing line after the rule.
"#,
    );
}

/// Fenced code in several languages, a long line and a fence without one.
pub(super) fn code(app: &mut App) {
    app.transcript.push_user("show the same change in a few languages");
    app.transcript.push_assistant(
        r#"```rust
/// Rows the pane keeps.
fn keep(rows: &[Row], limit: usize) -> &[Row] {
    let start = rows.len().saturating_sub(limit); // newest last
    &rows[start..]
}
```

```python
def keep(rows, limit):
    """Rows the pane keeps."""
    return rows[-limit:] if limit else []
```

```json
{ "rows": 24, "follow": true, "name": "pane" }
```

```bash
cargo test --locked -p horon-tui gallery:: -- --test-threads=1 | tail -n 5
```

```
a fence with no language name, drawn plain
```

```rust
let message = format!("a very long line that cannot fit any pane narrower than a hundred columns: {} {} {}", first, second, third);
```
"#,
    );
}

/// A small table, a table too wide for the pane and one full of wide text.
pub(super) fn tables(app: &mut App) {
    app.transcript.push_user("compare the three runs");
    app.transcript.push_assistant(
        r#"| run | rows | ms |
| --- | ---: | ---: |
| before | 1,204 | 18.4 |
| after | 1,204 | 9.1 |

| scene | width | height | glyphs | colours | frames | median ms | p95 ms | allocations | bytes written |
| --- | ---: | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |
| conversation | 120 | 40 | unicode | truecolor | 200 | 1.9 | 3.4 | 812 | 41,220 |
| tools-states | 120 | 40 | ascii | 256 | 200 | 2.6 | 4.1 | 1,044 | 39,018 |

| 항목 | 설명 | 상태 |
| --- | --- | --- |
| 한글 열 | 셀 폭 기준으로 줄을 나눕니다 | 통과 |
| 漢字と🙂 | 두 칸을 차지하는 글자 | 통과 |
"#,
    );
}

// ---------------------------------------------------------------------------
// Tool cards.
// ---------------------------------------------------------------------------

/// One card for every state a tool call can be in.
///
/// Newest last: the two calls the turn stops are ended before the live ones
/// start, because a stop ends every call still running.
pub(super) fn tools_states(app: &mut App) {
    app.transcript.push_user("run the checks and tell me what happened");
    replay(
        app,
        "s-done",
        "read",
        json!({ "path": "crates/tui/src/layout.rs" }),
        Some("fn render(app: &mut App) {}\n"),
        None,
    );
    replay(
        app,
        "s-failed",
        "bash",
        command("cargo test --locked"),
        Some("error[E0308]: mismatched types\n"),
        Some("exit status 101"),
    );
    replay(app, "s-empty", "bash", command("git status --short"), Some(""), None);
    gated(app, "s-wait", "bash", &command("cargo publish --dry-run"), "gate-1");
    for (call, request, decision) in [
        ("s-allowed", "gate-2", Decision::Allowed),
        ("s-always", "gate-3", Decision::AllowedAlways),
        ("s-denied", "gate-4", Decision::Denied),
        ("s-none", "gate-5", Decision::Unanswered),
    ] {
        gated(app, call, "bash", &command("cargo publish --dry-run"), request);
        app.transcript.decide_request(request, decision);
    }
    running(
        app,
        "s-stop",
        "grep",
        &json!({ "pattern": "block_source", "path": "crates/tui/src" }),
    );
    stop(app, TurnStopReason::Interrupted, "turn interrupted");
    running(
        app,
        "s-end",
        "grep",
        &json!({ "pattern": "Scroll", "path": "crates/tui/src" }),
    );
    stop(app, TurnStopReason::Failure, "the provider closed the connection");
    app.transcript.tool_start("s-prep", "bash");
    app.transcript.tool_input("s-prep", "{\"command\":\"cargo build --lo");
    running(app, "s-run", "read", &json!({ "path": "crates/tui/src/transcript.rs" }));
    busy(app);
}

/// Calls whose output runs longer than the preview, and ones that do not.
pub(super) fn tools_output(app: &mut App) {
    app.transcript
        .push_user("find the handlers and show what the build said");
    replay(
        app,
        "o-grep",
        "grep",
        json!({ "pattern": "pub fn handler", "path": "crates/tui/src" }),
        Some(&listing("src/module_", 30)),
        None,
    );
    replay(
        app,
        "o-short",
        "read",
        json!({ "path": "Cargo.toml" }),
        Some("[workspace]\nmembers = [\"crates/*\"]\n"),
        None,
    );
    replay(
        app,
        "o-fail",
        "bash",
        command("cargo build --locked -p horon-tui"),
        Some(
            "error[E0308]: mismatched types\n --> crates/tui/src/lib.rs:871:9\n  |\n  = note: expected `usize`, found `u16`\n",
        ),
        Some("cargo build failed with exit status 101: could not compile `horon-tui` (lib) due to 1 previous error"),
    );
    replay(app, "o-quiet", "bash", command("touch target/.marker"), None, None);
}

/// A kept output shown whole under its call, beside one still cut.
pub(super) fn tools_expanded(app: &mut App) {
    app.transcript
        .push_user("list the handlers, then open the whole second listing");
    for (id, prefix, lines) in [("e-cut", "src/first_", 24), ("e-open", "src/second_", 18)] {
        let input = json!({ "pattern": "pub fn handler", "path": "crates/tui/src" });
        app.transcript.tool_start(id, "grep");
        app.transcript.tool_input(id, &input.to_string());
        app.transcript.tool_exec(id);
        app.transcript
            .tool_done(id, "grep", Some(&listing(prefix, lines)), None);
    }
    // The key acts on the newest kept call, so the first listing stays cut.
    app.transcript.toggle_expand();
}

/// Finished, failed and running calls beside a message waiting for the turn.
pub(super) fn tools(app: &mut App) {
    busy(app);
    app.transcript.tool_done(
        "call-read",
        "read",
        Some("fn label(prefix: &str, name: &str) -> String {\n    format!(\"{prefix}: {name}\")\n}\n"),
        None,
    );
    app.transcript.tool_done(
        "call-bash",
        "bash",
        Some("error[E0308]: mismatched types\n --> crates/tui/src/lib.rs:871:9\n  |\n  = note: expected `usize`, found `u16`\n"),
        Some("exit status 101"),
    );
    app.transcript.tool_start("call-grep", "grep");
    app.transcript.tool_input(
        "call-grep",
        "{\"pattern\":\"block_source\",\"path\":\"crates/tui/src\"}",
    );
    app.transcript.push_queued("then run the workspace suite");
}

/// Shell calls: a short one, a multi-line script, a long line and a failure.
pub(super) fn bash(app: &mut App) {
    busy(app);
    app.transcript
        .push_user("build, then run the script that prepares the fixtures");
    replay(
        app,
        "b-done",
        "bash",
        command("cargo test --locked -p horon-tui gallery::"),
        Some(
            "running 6 tests\ntest gallery::tests::every_scene_exists ... ok\n\ntest result: ok. 6 passed; 0 failed\n",
        ),
        None,
    );
    replay(
        app,
        "b-fail",
        "bash",
        command("cargo clippy --locked -p horon-tui -- -D warnings"),
        Some("error: unused variable: `rows`\n --> crates/tui/src/pane.rs:41:9\n"),
        Some("exit status 101"),
    );
    replay(
        app,
        "b-long",
        "bash",
        command(&format!(
            "rg --files-with-matches --glob '*.rs' --glob '!target' 'fn handler' crates/tui/src crates/agent-sdk/src crates/harness-api/src | sort | xargs -n 1 -I {{}} sh -c 'echo {{}} && wc -l {{}}' {}",
            "| tee /tmp/handlers-report.txt".repeat(3)
        )),
        Some("crates/tui/src/layout.rs\n"),
        None,
    );
    running(
        app,
        "b-script",
        "bash",
        &command(
            "set -euo pipefail\ncd /Users/dev/projects/horon-agent\nfor scene in welcome tools-states diff; do\n  echo \"capturing $scene\"\n  cargo run --locked -p horon-tui -- --gallery=$scene\ndone\necho finished\nexport DONE=1\nls -la target\ndate\nwhoami\nuname -a\npwd",
        ),
    );
}

/// File tools whose output carries the diff: one file, many files, a long line.
pub(super) fn diff(app: &mut App) {
    app.transcript.push_user("apply the dock change and add the helper");
    replay(
        app,
        "d-edit",
        "edit",
        json!({ "path": "crates/tui/src/layout.rs" }),
        Some(concat!(
            "Edited crates/tui/src/layout.rs\n\nFile diff:\n```diff\n",
            "--- a/crates/tui/src/layout.rs\n+++ b/crates/tui/src/layout.rs\n@@ -40,5 +40,5 @@\n",
            " fn reserved(app: &App) -> u16 {\n     let rows = prompt_rows(app);\n",
            "-    let hint = u16::from(app.hint.is_some());\n+    let hint = u16::from(app.hint.is_some() && !boxed);\n",
            "     rows + hint\n }\n```\n"
        )),
        None,
    );
    replay(
        app,
        "d-patch",
        "apply_patch",
        json!({ "patch": "…" }),
        Some(concat!(
            "Applied 5 files\n\nFile diff:\n```diff\n",
            "--- a/crates/tui/src/dock.rs\n+++ b/crates/tui/src/dock.rs\n@@ -1,3 +1,3 @@\n //! The input dock.\n-const MAX_INPUT_ROWS: usize = 6;\n+const MAX_INPUT_ROWS: usize = 8;\n \n",
            "--- /dev/null\n+++ b/crates/tui/src/look.rs\n@@ -0,0 +1,3 @@\n+//! Shared card grammar.\n+\n+pub fn rail() {}\n",
            "--- a/crates/tui/src/old_box.rs\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-//! The old box.\n-pub fn boxed() {}\n",
            "--- a/crates/tui/src/a.rs\n+++ b/crates/tui/src/a.rs\n@@ -1,1 +1,1 @@\n-let a = 1;\n+let a = 2;\n",
            "--- a/crates/tui/src/b.rs\n+++ b/crates/tui/src/b.rs\n@@ -1,1 +1,1 @@\n-let b = 1;\n+let b = 2;\n```\n"
        )),
        None,
    );
    replay(
        app,
        "d-long",
        "write",
        json!({ "path": "docs/notes.md" }),
        Some(concat!(
            "Wrote docs/notes.md\n\nFile diff:\n```diff\n",
            "--- /dev/null\n+++ b/docs/notes.md\n@@ -0,0 +1,2 @@\n+# Notes\n",
            "+A very long added line that does not fit any narrow pane and has to wrap after the line number gutter, keeping its own indent.\n```\n"
        )),
        None,
    );
}

// ---------------------------------------------------------------------------
// Approvals and questions.
// ---------------------------------------------------------------------------

/// A parked approval with a long command and one more behind it.
pub(super) fn approval(app: &mut App) {
    busy(app);
    app.transcript
        .push_user("check what publishing would upload, without uploading");
    let first = command(
        "cargo publish --dry-run --locked -p horon-tui --allow-dirty && echo would upload | tee /tmp/publish-preview.txt && git diff --stat origin/main..HEAD -- crates/tui crates/agent-sdk",
    );
    gated(app, "a-1", "bash", &first, "req-7");
    gated(app, "a-2", "bash", &command("rm -rf target/debug"), "req-8");
    app.prompt = Some(approval_prompt("req-7", "bash"));
    app.waiting_prompts.push_back(approval_prompt("req-8", "bash"));
}

/// An approval whose call changes a file, so the card can show what changes.
pub(super) fn approval_diff(app: &mut App) {
    busy(app);
    app.transcript.push_user("do not hide the hint row on a boxed dock");
    let edit = json!({
        "path": "crates/tui/src/layout.rs",
        "old_string": "    let hint = u16::from(app.hint.is_some());",
        "new_string": "    let hint = u16::from(app.hint.is_some() && !boxed);",
    });
    gated(app, "ad-1", "edit", &edit, "req-9");
    app.prompt = Some(approval_prompt("req-9", "edit"));
}

/// A parked approval with one more behind it.
pub(super) fn prompt(app: &mut App) {
    app.prompt = Some(Prompt::approval(
        "req-7".to_string(),
        "bash: cargo publish --dry-run".to_string(),
    ));
    app.waiting_prompts.push_back(Prompt::approval(
        "req-8".to_string(),
        "bash: rm -rf target/debug".to_string(),
    ));
    app.transcript
        .push_user("check what publishing would upload, without uploading");
    app.transcript.push_queued("and then clean the debug profile");
}

/// A question with long options, a recommended one and a free-text way out.
pub(super) fn ask(app: &mut App) {
    busy(app);
    app.transcript.push_user("release this when the checks pass");
    let option = |label: &str, description: Option<&str>| AskOption {
        label: label.to_string(),
        description: description.map(str::to_string),
    };
    app.prompt = Some(Prompt::ask(
        "ask-1".to_string(),
        vec![
            AskQuestion {
                id: Some("channel".to_string()),
                question: "Which channel should this release go to?".to_string(),
                header: Some("Release".to_string()),
                options: vec![
                    option("stable", Some("everyone who updates gets it")),
                    option(
                        "beta, then stable after a week of reports and no regressions in the gallery",
                        Some("recommended while the layout is new"),
                    ),
                    option("nightly", None),
                    option("Other (type an answer)", None),
                ],
                recommended: Some(1),
                multi: false,
            },
            AskQuestion {
                id: Some("notes".to_string()),
                question: "Which notes should ship?".to_string(),
                header: None,
                options: vec![option("English", None), option("한국어", None)],
                recommended: None,
                multi: true,
            },
        ],
    ));
}

// ---------------------------------------------------------------------------
// Panels above the dock.
// ---------------------------------------------------------------------------

/// A todo list with every status, a group, a blocker and a change in flight.
pub(super) fn todos(app: &mut App) {
    busy(app);
    app.transcript.push_user("work through the redesign plan");
    let item = |id: &str, status: &str, content: &str| horon_agent_sdk::todo::TodoItem {
        id: id.to_string(),
        status: status.to_string(),
        content: content.to_string(),
        priority: "medium".to_string(),
        ..Default::default()
    };
    let mut blocked = item("t7", "blocked", "Capture the PTY frames");
    blocked.blocker = Some("waiting for the dock lane".to_string());
    let mut grouped = item("t2", "completed", "Write the rail helpers");
    grouped.group = Some("shared".to_string());
    let items = vec![
        item("t1", "completed", "Read the design brief"),
        grouped,
        item(
            "t3",
            "in_progress",
            "Draw the tool cards with a long title that has to be cut when the pane is narrow",
        ),
        item("t4", "pending", "Draw the input dock"),
        item("t5", "pending", "Draw the overlays"),
        item("t6", "cancelled", "Keep the old box"),
        blocked,
        item("t8", "pending", "Write the docs"),
        item("t9", "pending", "Run the benchmarks"),
        item("t10", "pending", "Release"),
    ];
    app.todos = crate::todo_panel::TodoPanel::from_snapshot(&items, Some("rev-4".to_string()));
    app.todos.begin_edit("t4".to_string(), "completed".to_string());
}

/// Children queued and running, more than the panel has rows for.
pub(super) fn subagents(app: &mut App) {
    busy(app);
    app.transcript
        .push_user("review the diff, run the tests and update the docs in parallel");
    let mut tick = |id: &str, name: &str, summary: &str| {
        app.subagents
            .observe(SESSION, id, &format!("task: {name}"), summary, false);
    };
    tick("c1", "reviewer", "agent: reviewer · deepseek-chat · high");
    tick("c1", "reviewer", "tool: grep");
    tick("c2", "tests", "running");
    tick("c2", "tests", "done: bash");
    tick("c3", "docs", "queued");
    tick("c4", "benchmarks", "queued");
    tick("c5", "release notes", "queued");
}

// ---------------------------------------------------------------------------
// The input dock and what pops up over it.
// ---------------------------------------------------------------------------

/// The command list opened by `/`, with a row past the first screenful chosen.
pub(super) fn slash(app: &mut App) {
    app.input.set_text("/");
    app.sync_slash();
    app.slash.move_by(2);
}

/// A command prefix nothing matches.
pub(super) fn slash_empty(app: &mut App) {
    app.input.set_text("/zzzq");
    app.sync_slash();
}

/// A path mention over a workspace that has folders and deep files.
pub(super) fn mention_popup(app: &mut App) {
    const FILES: &[&str] = &[
        "README.md",
        "docs/settings-reference.md",
        "crates/tui/src/settings.rs",
        "crates/tui/src/settings/registry.rs",
        "crates/tui/src/overlays/settings.rs",
        "crates/tui/src/overlays/settings/daemon_row_formatting_helpers.rs",
        "crates/agent-sdk/src/settings_watcher/reload_notifications_and_debounce.rs",
        "scripts/setup.sh",
    ];
    // A mention reads a real folder. The same empty files are kept in the
    // system's temporary folder under a fixed name, so the list is the same on
    // every run and the status line (which would show the path) leaves it out.
    let root = std::env::temp_dir().join("horon-tui-gallery-mentions");
    for file in FILES {
        let path = root.join(file);
        let made = path
            .parent()
            .is_some_and(|parent| std::fs::create_dir_all(parent).is_ok());
        if made && !path.exists() {
            // A file that cannot be made leaves its row out of the list.
            let _ = std::fs::write(&path, b"");
        }
    }
    app.cwd = Some(root.to_string_lossy().into_owned());
    app.workspace_is_local = true;
    app.workspace_known = true;
    app.statusline.left = vec![SegmentId::Status, SegmentId::Model];
    app.input.set_text("compare @set");
    app.sync_slash();
}

/// A draft taller than the dock, with a ghost suggestion after the caret.
pub(super) fn input_multiline(app: &mut App) {
    let draft = (1..=12)
        .map(|n| format!("line {n}: the dock shows eight rows and scrolls the rest inside"))
        .collect::<Vec<_>>()
        .join("\n");
    app.input.set_text(&draft);
    app.suggestions_enabled = true;
    let fingerprint = app.input.fingerprint();
    let text = app.input.text();
    if let Some(request) = app.suggestions.begin(fingerprint, &text) {
        app.suggestions
            .finish(&request, " and nothing hides the caret", std::time::Duration::ZERO);
    }
}

/// A draft carrying two images and a long paste as chips.
pub(super) fn attachments(app: &mut App) {
    let picture = |red: u8, blue: u8| {
        let pixels = image::RgbImage::from_fn(64, 40, |x, y| image::Rgb([red, (x * 3 + y) as u8, blue]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(pixels)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .map(|()| bytes)
            .map_err(|error| crate::attachments::ImageError::from(error.to_string().as_str()))
            .and_then(crate::attachments::Image::from_bytes)
    };
    app.input.insert_text("compare ");
    app.attach_image(picture(200, 40));
    app.input.insert_text("with ");
    app.attach_image(picture(30, 180));
    app.input.insert_text("and read ");
    app.attach_text("fn main() {\n    println!(\"a long paste\");\n}\n".repeat(40));
    app.input.insert_text("before answering");
}

/// Messages waiting for the running turn, more than the dock shows.
pub(super) fn queue(app: &mut App) {
    busy(app);
    app.transcript.push_user("start with the dock");
    for text in [
        "then run the workspace suite",
        "and write the changelog entry for the new dock",
        "after that, open the pull request against dev",
        "finally clean the debug profile and the temporary worktrees",
        "one more thing: check the narrow widths again",
    ] {
        app.queue.push(Message::new(text.to_string(), None));
    }
}

// ---------------------------------------------------------------------------
// Notices, errors and the connection.
// ---------------------------------------------------------------------------

/// Information, warnings, a failure, a cache miss and a finished turn.
pub(super) fn notices(app: &mut App) {
    app.transcript
        .push_notice("session saved to /Users/dev/.horon-agent/sessions/01J9GALLERY");
    app.transcript
        .push_warning("settings: unknown key `tui.nope` in /Users/dev/.horon-agent/tui.toml");
    app.transcript
        .push_warning("the provider rate-limited this request; retrying in 8 seconds (attempt 2 of 5)");
    app.transcript.push_notice(
        "/help\n  /model      choose the model\n  /effort     choose the reasoning effort\n  /resume     open a stored session",
    );
    app.transcript.push_cache_miss(crate::transcript::CacheMiss {
        cause: crate::transcript::CacheCause::Tools,
        missed_tokens: 41_200,
    });
    app.apply_event(&ApiEvent::BackgroundOutput {
        session_id: "01J9GALLERYFIXTURE".to_string(),
        text: "job-3 stdout: 118 of 120 tests passed".to_string(),
    });
    app.transcript.set_turn_usage(true);
    app.transcript.begin_turn();
    app.apply_event(&ApiEvent::TokenUsage {
        session_id: SESSION.to_string(),
        input: 90,
        output: 2_400,
        cache_read_input: Some(31_000),
        cache_creation_input: None,
    });
    app.transcript.end_turn();
}

/// A connection banner of several lines over a transcript that stays readable.
pub(super) fn error(app: &mut App) {
    app.disconnected = true;
    app.banner = Some(
        "cannot reach the harness at /run/user/501/horon/agent.sock: connection refused\n\
         the client stays open so the conversation can be read\n\
         start the daemon with `horon-agent daemon` and press Ctrl-C to leave"
            .to_string(),
    );
    app.transcript.tool_done(
        "call-tests",
        "bash",
        Some("test result: FAILED. 128 passed; 1 failed\n"),
        Some("1 test failed"),
    );
    app.transcript
        .push_warning("settings: unknown key `tui.nope` in /Users/dev/.horon-agent/tui.toml");
    app.transcript
        .push_warning("keys: \"transcript.page_up\" is bound to PgUp twice");
    app.transcript
        .push_notice("the conversation stays readable while nothing can be sent; Ctrl-C leaves");
}

/// A banner while the client retries the connection.
pub(super) fn reconnecting(app: &mut App) {
    app.disconnected = true;
    app.session_status = Some("reconnecting".to_string());
    app.banner = Some(crate::i18n::screen(app.language, crate::i18n::ScreenKey::BannerReconnecting).to_string());
    app.transcript.push_user("keep going with the migration");
    app.transcript
        .push_assistant("Running the migration in the background; I will report when it ends.");
    app.transcript
        .push_notice("connection lost; retrying in 8 seconds (attempt 3)");
}

/// A long conversation read from above: the view is held and output arrived.
pub(super) fn scroll_held(app: &mut App) {
    for n in 1..=14 {
        app.transcript
            .push_user(format!("question {n}: how does the pane measure block {n}?"));
        app.transcript.push_assistant(format!(
            "Answer {n}: the pane wraps block {n} against its width and keeps the row count.\n\nThe count is reused until the block changes."
        ));
    }
    app.scroll.up(12);
    app.scroll.observe(crate::scroll::Mark::new(0, 0, 0));
}

// ---------------------------------------------------------------------------
// Status line, reports and cards.
// ---------------------------------------------------------------------------

/// Tokens, the context share, session totals and cost, near the limit.
pub(super) fn statusline_usage(app: &mut App) {
    app.tokens = Some(TokenTotals {
        input: 150_000,
        output: 4_200,
        cache_read: 38_000,
        cache_creation: 0,
    });
    app.usage = Some(UsageTotals {
        input: Some(1_204_332),
        output: Some(88_104),
        cache_read: Some(901_220),
        cache_creation: Some(0),
    });
    app.cost = Some(3.42);
    app.statusline.right = vec![
        SegmentId::Tokens,
        SegmentId::ContextPct,
        SegmentId::Usage,
        SegmentId::Cost,
        SegmentId::Pending,
    ];
    app.transcript.push_user("how full is the context?");
    app.transcript
        .push_assistant("About 96% of the window is in use; the next request may need a compaction.");
}

/// The context breakdown at three fills, and a report of another command.
pub(super) fn context_report(app: &mut App) {
    let report = |messages: u64, window: u64| ContextReport {
        system: 11_400,
        tools: 24_800,
        tool_count: 38,
        deferred_count: 12,
        messages,
        message_count: 142,
        window,
    };
    app.transcript.push_context(report(61_300, 200_000));
    app.transcript.push_context(report(160_000, 200_000));
    app.transcript.push_context(report(10_000, 0));
    let data = json!({
        "session": "01J9GALLERYFIXTURE",
        "model": "deepseek-chat",
        "messages": 142,
        "skills": { "loaded": 6, "available": 14 },
        "note": "the session is near its context limit",
    });
    if let Some(report) = crate::report::Report::from_answer(RuntimeCommand::Info, &data, &data.to_string()) {
        app.transcript.push_report(report);
    }
}

/// Read-only A2UI cards: one that fits and one longer than the card allows.
pub(super) fn a2ui(app: &mut App) {
    app.transcript.push_user("show the deploy checklist");
    let short = "[A2UI surface: deploy]\nDeploy checklist\n- Build artifacts ready\n- Smoke tests: 12 of 12 passed\n- Rollback plan attached\n[Button] Approve   [Button] Cancel";
    app.transcript
        .push_a2ui_card(crate::a2ui::A2uiCard::from_rendered_block(short));
    let long = (1..=45)
        .map(|n| format!("- Row {n}: a line of a long card that keeps going"))
        .collect::<Vec<_>>()
        .join("\n");
    app.transcript
        .push_a2ui_card(crate::a2ui::A2uiCard::from_rendered_block(&format!(
            "[A2UI surface: inventory]\n{long}"
        )));
}

// ---------------------------------------------------------------------------
// Overlays.
// ---------------------------------------------------------------------------

/// Stored sessions: a current one, a pinned one, wide titles and long ones.
pub(super) fn picker_sessions(app: &mut App) {
    let rows = vec![
        Row::new("Redesign the terminal UI", "01J9A")
            .with_detail("3 min ago")
            .marked(true),
        Row::new("Fix the reconnect loop", "01J9B")
            .with_detail("2 h ago")
            .pinned(true),
        Row::new(
            "한글 입력이 깨지는 문제를 조사하고 폭 계산을 고치는 긴 세션 제목",
            "01J9C",
        )
        .with_detail("yesterday"),
        Row::new(
            "A session whose title is far longer than any picker is wide, so it has to be cut with an ellipsis",
            "01J9D",
        )
        .with_detail("3 days ago"),
        Row::new("漢字と🙂 テスト", "01J9E").with_detail("last week"),
        Row::new("Benchmark the frame profile", "01J9F").with_detail("2 weeks ago"),
        Row::new("Docs pass", "01J9G").with_detail("a month ago"),
        Row::new("Release notes", "01J9H").with_detail("2 months ago"),
        Row::new("Clean the worktrees", "01J9I").with_detail("3 months ago"),
        Row::new("Try the new theme", "01J9J").with_detail("3 months ago"),
        Row::new("Memory parity", "01J9K").with_detail("4 months ago"),
        Row::new("Bridge retries", "01J9L").with_detail("5 months ago"),
    ];
    app.picker = Some(Picker::at(
        Kind::Sessions,
        "Resume a session",
        rows,
        "no sessions stored",
        2,
    ));
}

/// The models the session can switch to, filtered by what was typed.
pub(super) fn picker_models(app: &mut App) {
    let rows = vec![
        Row::new("deepseek-chat", "deepseek-chat")
            .with_detail("128K · $0.27/M")
            .marked(true),
        Row::new("deepseek-reasoner", "deepseek-reasoner").with_detail("128K · $0.55/M"),
        Row::new("claude-sonnet-5-5", "claude-sonnet-5-5").with_detail("1M · $3/M"),
        Row::new("claude-haiku-5-5", "claude-haiku-5-5").with_detail("200K · $0.8/M"),
        Row::new("gpt-5-mini", "gpt-5-mini").with_detail("400K · $0.25/M"),
    ];
    let mut picker = Picker::new(Kind::Models, "Switch model", rows, "no models");
    for character in "chat".chars() {
        picker.on_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    app.picker = Some(picker);
}

/// A list with nothing to offer.
pub(super) fn picker_empty(app: &mut App) {
    app.picker = Some(Picker::new(
        Kind::Sessions,
        "Resume a session",
        Vec::new(),
        "no sessions stored for this directory",
    ));
}

/// A list whose rows are still on their way from the harness.
pub(super) fn picker_loading(app: &mut App) {
    app.picker = Some(Picker::loading(
        Kind::Models,
        "Switch model",
        "asking the harness for its models…",
    ));
}

/// The settings screen on a tab with toggles, choices and numbers.
pub(super) fn settings(app: &mut App) {
    let mut overlay = SettingsOverlay::with_settings(
        std::path::PathBuf::from("/Users/dev/.horon-agent/themes"),
        &app.settings,
    );
    overlay.select_tab("Appearance");
    app.overlay = Some(overlay);
}

/// The information panel: a report longer than the panel, with wide text.
pub(super) fn info(app: &mut App) {
    let rows = (1..=40)
        .map(|n| {
            format!(
                "row {n:02}  session 01J9GALLERY{n:02}  모델 deepseek-chat  漢字 {}",
                n * 913
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    app.info = Some(InfoOverlay::new("session info", format!("Session\n\n{rows}\n")));
}

/// A side question while its answer streams in.
pub(super) fn side_streaming(app: &mut App) {
    let mut side = SideOverlay::starting(
        1,
        "why does the dock hide its hint row on short terminals?".to_string(),
        None,
    );
    side.started("side-1".to_string());
    side.progress("reading crates/tui/src/layout.rs".to_string());
    side.append("The dock switches to its frameless form below fourteen rows, ");
    side.append("and the hint moves into the border only when the box is drawn");
    app.side = Some(side);
}

/// A side question that was answered.
pub(super) fn side_done(app: &mut App) {
    let mut side = SideOverlay::starting(
        2,
        "why does the dock hide its hint row on short terminals?".to_string(),
        None,
    );
    side.started("side-2".to_string());
    side.done(
        "Below fourteen rows the dock keeps today's frameless layout: a status row, the draft rows and a hint row.\n\nOnly the boxed form folds the hint into its bottom border."
            .to_string(),
    );
    app.side = Some(side);
}

/// A side question that failed.
pub(super) fn side_failed(app: &mut App) {
    let mut side = SideOverlay::starting(
        3,
        "why does the dock hide its hint row on short terminals?".to_string(),
        None,
    );
    side.failed("the side question could not start: connection refused (/run/user/501/horon/agent.sock)".to_string());
    app.side = Some(side);
}

// ---------------------------------------------------------------------------
// Text shapes.
// ---------------------------------------------------------------------------

/// Double-width text, so a pane that forgets cell widths shows it.
pub(super) fn unicode(app: &mut App) {
    app.transcript
        .push_user("좁은 터미널에서도 한글·漢字·かな·🙂가 깨지지 않아야 합니다");
    app.transcript.push_assistant(
        "줄바꿈은 글자 수가 아니라 셀 너비로 계산합니다.\n\
         \n\
         全角文字는 두 칸을 차지하고, 이모지 🙂도 두 칸입니다.\n\
         \n\
         긴 경로 하나: /Users/dev/프로젝트/호론-에이전트/crates/tui/src/transcript.rs\n",
    );
    app.transcript
        .push_notice("한 줄 안에서 漢字와 ASCII가 섞여도 줄이 넘치지 않아야 합니다");
}

/// Long Korean prose, a Korean path, a Korean tool output and an emoji.
pub(super) fn korean_long(app: &mut App) {
    app.transcript
        .push_user("설계 메모를 읽고 어떤 부분이 아직 정해지지 않았는지 정리해 주세요 🚀 급하지는 않습니다");
    replay(
        app,
        "k-read",
        "read",
        json!({ "path": "/Users/dev/프로젝트/호론-에이전트/문서/설계-메모-최종본.md" }),
        Some(
            "# 설계 메모\n\n입력 도크는 높이가 열네 줄 이상이고 폭이 마흔 칸 이상일 때만 테두리 상자로 그립니다. 그보다 작으면 지금과 같은 테두리 없는 배치를 그대로 씁니다.\n\n## 남은 질문\n- 한글 경로가 긴 도구 카드의 머리줄은 어디서 잘라야 하는가\n- 이모지 🙂가 줄 끝에 걸리면 다음 줄로 넘기는가\n",
        ),
        None,
    );
    app.transcript.push_assistant(
        "아직 정해지지 않은 부분은 두 가지입니다. 첫째, 한글 경로가 길 때 도구 카드의 머리줄을 어디에서 자를지가 정해지지 않았습니다. 지금은 경로 앞쪽을 말줄임표로 줄이지만, 파일 이름만 보이면 어느 폴더의 파일인지 알기 어렵다는 의견이 있습니다.\n\n둘째, 이모지가 줄 끝에 걸릴 때의 처리입니다. 이모지는 두 칸을 차지하므로 한 칸만 남은 줄에는 들어가지 않고 다음 줄로 넘어가야 합니다 🙂 이 규칙은 `wrap.rs`가 이미 지키고 있어서 새로 할 일은 없습니다.\n\n- 머리줄 자르는 위치: 결정 필요\n- 이모지 줄바꿈: 이미 해결됨\n",
    );
    app.transcript.push_notice(
        "한 줄 안에서 漢字와 ASCII가 섞여도 줄이 넘치지 않아야 합니다 — 긴 설명이 이어질 때에도 마찬가지입니다",
    );
}

/// Auto-planned table small multiples and an explicit `chart` fence.
pub(super) fn charts(app: &mut App) {
    app.transcript
        .push_user("스폰 변경 전후 지표와 단계별 처리량을 비교해 주세요");
    app.transcript.push_assistant(
        "| 지표 | 스폰 반영 전 | 반영 후 |\n\
         | --- | ---: | ---: |\n\
         | 분당 경험치 | 103,369 | **355,108** |\n\
         | 맵 아래쪽 장식 발판에 있던 시간 | 54% | **0%** |\n\
         | 사다리·줄 위에 있던 시간 | 12% | 22% |\n\
         | 맞은 횟수 | 20 | 24 |\n\
         \n\
         ```chart\n\
         title: Pipeline throughput\n\
         kind: bar\n\
         polarity: higher\n\
         parse: 420 tok/s\n\
         plan: 380 tok/s\n\
         render: **610 tok/s**\n\
         ```\n",
    );
}

/// Every value the renderer reads is missing or empty.
pub(super) fn empty_values(app: &mut App) {
    app.provider = None;
    app.model = None;
    app.reasoning_effort = None;
    app.cwd = None;
    app.session_id = None;
    app.session_status = None;
    app.tokens = None;
    app.transcript.push_user("…");
    app.transcript.push_assistant("");
    replay(app, "v-call", "bash", json!({}), Some(""), None);
    replay(app, "v-none", "read", json!({ "path": "" }), None, None);
    app.transcript.push_context(ContextReport {
        system: 0,
        tools: 0,
        tool_count: 0,
        deferred_count: 0,
        messages: 0,
        message_count: 0,
        window: 0,
    });
    app.transcript.push_notice("");
}

/// A mix meant for 40 to 60 columns: long names, a failure, a list and a table.
pub(super) fn narrow(app: &mut App) {
    busy(app);
    app.transcript
        .push_user("check crates/tui/src/overlays/settings/daemon_row_formatting_helpers.rs");
    replay(
        app,
        "n-read",
        "read",
        json!({ "path": "crates/tui/src/overlays/settings/daemon_row_formatting_helpers.rs" }),
        Some("pub fn format_row() {}\n"),
        None,
    );
    replay(
        app,
        "n-fail",
        "bash",
        command("cargo test --locked -p horon-tui overlays::settings::daemon"),
        Some("test overlays::settings::daemon::formats ... FAILED\n"),
        Some("exit status 101"),
    );
    gated(
        app,
        "n-gate",
        "bash",
        &command("rm -rf target/debug/incremental"),
        "gate-9",
    );
    running(
        app,
        "n-run",
        "grep",
        &json!({ "pattern": "format_row", "path": "crates/tui/src" }),
    );
    app.transcript.push_assistant(
        "## Result\n\n- **1** failure\n- `format_row` is unused\n\n| name | state |\n| --- | --- |\n| daemon | failed |\n\n```rust\nlet row = format_row(&daemon, width);\n```\n",
    );
    app.transcript.push_warning("settings: unknown key `tui.nope`");
    app.prompt = Some(approval_prompt("gate-9", "bash"));
}
