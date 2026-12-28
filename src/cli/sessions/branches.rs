//! `session inspect` and `session select`: a session that has more than one head.
//!
//! A session gets a second head when two machines continued it apart and one then
//! imports the bundle of the other. Both histories stay, and nothing but a person
//! decides which one goes on here.
use crate::session::event_store_api as store;

use super::{code_name, emit, layout_name, parse_id, store_paths};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;

/// Continue one branch of a session on this machine. The others stay stored.
pub(super) fn select(home: &Path, session: &str, head: &str, json_output: bool) -> Result<()> {
    let id = parse_id(session)?;
    let paths = store_paths(home);
    if store::reader::layout(&paths, &id)? != Some(store::reader::SourceLayout::Canonical) {
        bail!(
            "session {} has no event log under {}",
            id.as_str(),
            paths.root().display()
        );
    }
    let graph = store::EventGraph::open(&paths, &id)?;
    let heads: Vec<&str> = graph.heads().iter().map(store::EventId::as_str).collect();
    let matching: Vec<&&str> = heads.iter().filter(|known| known.starts_with(head)).collect();
    let [chosen] = matching.as_slice() else {
        bail!(
            "`{head}` names {} heads of session {}; its heads are {}",
            if matching.is_empty() { "none of the" } else { "several" },
            id.as_str(),
            heads.join(", ")
        );
    };
    store::selection::select(&paths, &id, &store::EventId::parse(chosen)?)?;
    let report = json!({"session_id": id.as_str(), "selected_head": chosen, "heads": heads});
    if json_output {
        return emit(true, &report);
    }
    println!("{} continues at {chosen}", id.as_str());
    Ok(())
}

/// How each branch of a session ends.
fn branches(graph: &store::EventGraph) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for head in graph.heads() {
        let view = graph.replay(Some(head))?;
        let last = view
            .messages()
            .iter()
            .rev()
            .map(|message| message.message.content_preview())
            .find(|text| !text.trim().is_empty());
        rows.push(json!({
            "head": head.as_str(),
            "messages": view.messages().len(),
            "updated_at": view.metadata().updated_at,
            "last_message": last,
        }));
    }
    Ok(rows)
}

/// How many events this machine has of a session, `0` for one it does not know.
pub(super) fn event_count(paths: &store::SessionPaths, id: &store::SessionId) -> Result<usize> {
    // A first import creates the store.
    if !paths.root().try_exists()? || !paths.events_log(id)?.try_exists()? {
        return Ok(0);
    }
    Ok(store::full_scan(paths, id)?.events.len())
}

/// Show one session's layout, heads, archive state and damage.
pub(super) fn inspect(home: &Path, session: &str, json_output: bool) -> Result<()> {
    let id = parse_id(session)?;
    let paths = store_paths(home);
    let Some(layout) = store::reader::layout(&paths, &id)? else {
        bail!(
            "session {} has no original under {}",
            id.as_str(),
            paths.root().display()
        );
    };
    let mut report = json!({"session_id": id.as_str(), "layout": layout_name(layout)});
    match layout {
        store::reader::SourceLayout::Canonical => {
            let log = paths.events_log(&id)?;
            let scan = store::full_scan(&paths, &id)?;
            report["log"] = json!(log.display().to_string());
            report["events"] = json!(scan.events.len());
            report["complete_offset"] = json!(scan.complete_offset);
            report["torn_tail_bytes"] = json!(scan.torn_tail.len());
            report["damage"] = match &scan.damage {
                Some(error) => json!({"code": code_name(error.code), "message": error.message}),
                None => Value::Null,
            };
            if scan.damage.is_none() && scan.torn_tail.is_empty() {
                let graph = store::EventGraph::open(&paths, &id)?;
                let heads: Vec<String> = graph.heads().iter().map(|head| head.as_str().to_owned()).collect();
                report["heads"] = json!(&heads);
                if heads.len() > 1 {
                    report["branches"] = json!(branches(&graph)?);
                }
                let view = store::selection::replay(&paths, &id, &graph)?;
                // With several heads and no choice, `view` is what they share.
                let chosen = heads.len() < 2 || store::selection::selected(&paths, &id)?.is_some();
                report["selected_head"] = json!(chosen.then(|| view.head().as_str()));
                report["messages"] = json!(view.messages().len());
                report["title"] = json!(view.metadata().title);
                report["custom_title"] = json!(view.metadata().custom_title);
                report["saved"] = json!(view.metadata().saved);
                report["working_dir"] = json!(view.metadata().working_dir);
                report["archived"] = json!(view.archive().is_some_and(|state| state.archived));
                report["compaction"] = json!(view.compaction().is_some());
                report["auxiliary"] = json!(view.auxiliary().len());
                report["blocked"] = json!(view.blocked().len());
            }
        }
        store::reader::SourceLayout::Legacy => {
            match store::legacy::LegacySource::new(home, id.clone()).and_then(|source| source.read()) {
                Ok(read) => {
                    report["messages"] = json!(read.messages.len());
                    report["title"] = json!(read.metadata.title);
                    report["custom_title"] = json!(read.metadata.custom_title);
                    report["working_dir"] = json!(read.metadata.working_dir);
                    report["saved"] = json!(read.metadata.saved);
                    report["diagnostics"] = json!(read.diagnostics);
                    report["migration_required"] = json!(false);
                }
                Err(error) if error.code == store::StoreErrorCode::MigrationRequired => {
                    report["migration_required"] = json!(true);
                    report["message"] = json!(error.message);
                    report["index_import_available"] = json!(crate::cli::index_import::AVAILABLE);
                    if !crate::cli::index_import::AVAILABLE {
                        report["remedy"] = json!(crate::cli::index_import::remedy());
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    if json_output {
        return emit(true, &report);
    }
    println!("session: {}", report["session_id"].as_str().unwrap_or(""));
    println!("layout:  {}", report["layout"].as_str().unwrap_or(""));
    for key in [
        "log",
        "events",
        "heads",
        "selected_head",
        "messages",
        "title",
        "archived",
        "compaction",
        "torn_tail_bytes",
        "damage",
        "migration_required",
        "remedy",
    ] {
        if let Some(value) = report.get(key).filter(|value| !value.is_null()) {
            println!("{key}: {value}");
        }
    }
    for branch in report["branches"].as_array().into_iter().flatten() {
        println!(
            "branch {}: {} messages, last {}: {}",
            branch["head"].as_str().unwrap_or(""),
            branch["messages"],
            branch["updated_at"].as_str().unwrap_or(""),
            branch["last_message"].as_str().unwrap_or("")
        );
    }
    Ok(())
}
