//! Notebooks through the text form, and through `read`, `edit` and `write`.

use super::*;
use crate::tool::{Tool, ToolContext, ToolExecutionMode};
use serde_json::json;

/// Two cells as Jupyter writes them, with an output whose number has more digits
/// than a float keeps.
const NOTEBOOK: &str = r##"{
 "cells": [
  {
   "cell_type": "markdown",
   "id": "intro",
   "metadata": {},
   "source": [
    "# Title\n",
    "Text"
   ]
  },
  {
   "cell_type": "code",
   "execution_count": 3,
   "id": "calc",
   "metadata": {"tags": ["keep"]},
   "outputs": [
    {
     "data": {
      "application/vnd.plot+json": {"x": [0.12345678901234567890]},
      "image/png": "aGVsbG8=",
      "text/plain": ["<Figure>"]
     },
     "metadata": {},
     "output_type": "display_data"
    },
    {"name": "stdout", "output_type": "stream", "text": ["42\n"]}
   ],
   "source": "x = 41\nprint(x + 1)"
  }
 ],
 "metadata": {"kernelspec": {"name": "python3"}},
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;

const TEXT: &str = "# %% [markdown] id=intro\n# Title\nText\n# %% [code] id=calc\nx = 41\nprint(x + 1)\n";

fn opened(json: &str) -> (String, Notebook) {
    let (text, notebook) = open(Path::new("a.ipynb"), json.to_string());
    (text, notebook.expect("a notebook"))
}

fn cells(json: &str) -> Vec<Value> {
    let notebook: Value = serde_json::from_str(json).expect("JSON");
    notebook["cells"].as_array().expect("cells").clone()
}

#[test]
fn unchanged_cells_keep_every_byte() {
    let (text, notebook) = opened(NOTEBOOK);
    assert_eq!(text, TEXT);
    assert_eq!(notebook.with_text(&text).expect("unchanged"), NOTEBOOK);

    let json = notebook
        .with_text(&text.replace("# Title", "# New"))
        .expect("one change");
    assert_eq!(json, NOTEBOOK.replace("# Title", "# New"));
}

#[test]
fn a_changed_code_cell_loses_its_results_and_keeps_its_metadata() {
    let (text, notebook) = opened(NOTEBOOK);
    let json = notebook.with_text(&text.replace("x = 41", "x = 42")).expect("change");
    let cell = &cells(&json)[1];
    assert_eq!(cell["source"], json!(["x = 42\n", "print(x + 1)"]));
    assert_eq!((&cell["outputs"], &cell["execution_count"]), (&json!([]), &Value::Null));
    assert_eq!(
        (&cell["id"], &cell["metadata"]["tags"]),
        (&json!("calc"), &json!(["keep"]))
    );
}

#[test]
fn cells_can_be_added_moved_and_removed() {
    let (_, notebook) = opened(NOTEBOOK);
    let text = "# %% [code] id=calc\nx = 41\nprint(x + 1)\n# %% [code]\ny = 1\n\n\n# %% [raw] id=new-one\nz";
    let json = notebook.with_text(text).expect("reorder");
    let cells = cells(&json);
    assert_eq!(cells.len(), 3);
    assert_eq!(cells[0]["execution_count"], json!(3), "a moved cell keeps its results");
    assert_eq!(
        (&cells[1]["source"], &cells[1]["outputs"]),
        (&json!(["y = 1"]), &json!([]))
    );
    assert!(valid_id(cells[1]["id"].as_str().expect("an id")));
    assert_eq!((&cells[2]["id"], cells[2].get("outputs")), (&json!("new-one"), None));

    let twice = notebook
        .with_text("# %% [raw] id=same\na\n# %% [raw] id=same\nb\n")
        .expect("one id, two cells");
    let ids: HashSet<String> = super::tests::cells(&twice)
        .iter()
        .map(|cell| cell["id"].to_string())
        .collect();
    assert_eq!(ids.len(), 2, "an id names one cell");

    let empty = notebook.with_text("").expect("no cells");
    let (text, notebook) = opened(&empty);
    assert_eq!(text, "");
    assert_eq!(
        super::tests::cells(&notebook.with_text("# %% [code]\n1").expect("a first cell")).len(),
        1
    );
}

#[test]
fn compact_and_old_notebooks_work_without_ids() {
    let compact = r#"{"cells":[{"cell_type":"code","metadata":{},"source":"a","outputs":[],"execution_count":null}],"metadata":{},"nbformat":4,"nbformat_minor":4}"#;
    let (text, notebook) = opened(compact);
    assert_eq!(text, "# %% [code] n=1\na\n");
    let json = notebook
        .with_text("# %% [code] n=1\na\n# %% [markdown]\nb\n")
        .expect("add");
    let expected = r#"},{"cell_type":"markdown","metadata":{},"source":["b"]}],"metadata""#;
    assert!(json.contains(expected), "{json}");
}

#[test]
fn a_notebook_that_cannot_be_shown_without_loss_stays_json() {
    let marked = NOTEBOOK.replace("x = 41", "# %% [code]");
    for content in [marked.as_str(), "{", r#"{"nbformat": 3, "cells": []}"#] {
        let (text, notebook) = open(Path::new("a.ipynb"), content.to_string());
        assert!(notebook.is_none() && text == content);
    }
    assert!(open(Path::new("a.json"), NOTEBOOK.to_string()).1.is_none());
    let error = opened(NOTEBOOK).1.with_text("x = 1\n").expect_err("no heading");
    assert!(error.to_string().contains("# %% [code]"), "{error}");
}

fn ctx(folder: &Path) -> ToolContext {
    ToolContext {
        session_id: "notebook-tests".to_string(),
        message_id: "message".to_string(),
        tool_call_id: "call".to_string(),
        working_dir: Some(folder.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// Edit counts are written to the agent's home, which must not be the user's.
struct Home {
    old: Option<std::ffi::OsString>,
    _folder: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("a home");
        let old = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", folder.path());
        Self { old, _folder: folder }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match self.old.take() {
            Some(old) => crate::env::set_var("HORON_HOME", old),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn read_edit_and_write_work_on_cells() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("a.ipynb");
    std::fs::write(&path, NOTEBOOK).expect("seed");
    let ctx = ctx(folder.path());
    let on_disk = || std::fs::read_to_string(&path).expect("read back");

    let read = crate::tool::read::ReadTool::new();
    let input = json!({"file_path": "a.ipynb", "hashline": false});
    let shown = read.execute(input, ctx.clone()).await.expect("read").output;
    assert!(shown.contains("4\t# %% [code] id=calc\n"), "{shown}");
    assert!(
        shown.contains("id=calc:\n[application/vnd.plot+json]\n[image/png, 8 bytes]\n<Figure>\n42\n"),
        "{shown}"
    );
    // A kernel ran the notebook: the cells are the same, the outputs are not.
    std::fs::write(&path, NOTEBOOK.replace("42\\n", "43\\n")).expect("run");
    let input = json!({"file_path": "a.ipynb", "hashline": false});
    let again = read.execute(input, ctx.clone()).await.expect("read again").output;
    assert!(again.contains("<Figure>\n43\n"), "{again}");
    let raw = read
        .execute(json!({"file_path": "a.ipynb:raw"}), ctx.clone())
        .await
        .expect("raw");
    assert!(raw.output.contains("\"nbformat\": 4"), "{}", raw.output);

    let edit = json!({"file_path": "a.ipynb", "old_string": "x + 1", "new_string": "x + 2"});
    crate::tool::edit::EditTool::new()
        .execute(edit, ctx.clone())
        .await
        .expect("edit");
    assert_eq!(cells(&on_disk())[1]["source"], json!(["x = 41\n", "print(x + 2)"]));

    let write = json!({"file_path": "b.ipynb", "content": "# %% [markdown]\nHello\n"});
    let tool = crate::tool::write::WriteTool::new();
    let wrote = tool.execute(write, ctx.clone()).await.expect("write");
    assert!(!wrote.output.contains("not a notebook"), "{}", wrote.output);
    let written = std::fs::read_to_string(folder.path().join("b.ipynb")).expect("the new notebook");
    assert_eq!(cells(&written)[0]["source"], json!(["Hello"]));

    let bare = json!({"file_path": "c.ipynb", "content": "x = 1\n"});
    let wrote = tool.execute(bare, ctx).await.expect("write").output;
    assert!(wrote.contains("not a notebook yet"), "{wrote}");
}
