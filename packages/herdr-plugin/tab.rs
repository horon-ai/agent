//! Sync a single-terminal Herdr tab without adopting names set by another client.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use horon_agent_sdk::{Transport, UnixTransport};
use serde_json::{Value, json};

const APP: &str = "herdr-app";
const ATTEMPTS: usize = 3;

pub(super) fn sync(terminal: &str, socket: &Path, title: &str, directory: &Path) -> Result<(), String> {
    sync_with(terminal, socket, title, directory, |method, params| {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
        exchange(socket, &format!("{request}\n")).map_err(|e| format!("{method}: {e}"))
    })
}

fn exchange(socket: &Path, request: &str) -> Result<Value, String> {
    // Core uses literal pipe names, while the SDK hashes logical paths on Windows.
    if std::env::consts::FAMILY == "windows" {
        let name = socket
            .to_str()
            .filter(|s| !s.is_empty() && !s.contains(['/', '\\', ':']))
            .ok_or("invalid Core pipe name")?;
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\{name}"))
            .map_err(|e| e.to_string())?;
        pipe.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
        return reply(BufReader::new(pipe));
    }
    let stream = UnixTransport::connect(socket).map_err(|e| e.to_string())?;
    let shutdown = stream.shutdown_handle().ok_or("Core transport cannot shut down")?;
    let (reader, mut writer) = Box::new(stream).split().map_err(|e| e.to_string())?;
    // Closing the sender on return cancels the watchdog, including on I/O failure.
    let (_done, cancel) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .spawn(move || {
            if matches!(
                cancel.recv_timeout(Duration::from_secs(3)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                shutdown();
            }
        })
        .map_err(|e| e.to_string())?;
    writer.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    reply(reader)
}

fn reply(reader: impl BufRead) -> Result<Value, String> {
    let mut line = String::new();
    reader
        .take(8 * 1024 * 1024)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    if !line.ends_with('\n') {
        return Err("incomplete or oversized Core reply".into());
    }
    let frame: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    if frame["id"] != 1 {
        return Err("unexpected Core reply id".into());
    }
    Ok(frame)
}

fn result(mut frame: Value) -> Result<Value, String> {
    if let Some(error) = frame.get("error") {
        return Err(error["message"].as_str().unwrap_or("Core RPC failed").into());
    }
    frame
        .get_mut("result")
        .map(Value::take)
        .ok_or_else(|| "missing Core result".into())
}

fn sync_with(
    terminal: &str,
    socket: &Path,
    title: &str,
    directory: &Path,
    mut rpc: impl FnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    if terminal.is_empty() || title.trim().is_empty() {
        return Ok(());
    }
    for _ in 0..ATTEMPTS {
        let info = result(rpc("terminal.get", json!({"terminal":terminal}))?)?;
        let labels = &info["labels"];
        let Some(tab) = labels["herdr.tab"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let space = labels["herdr.space"].as_str().filter(|id| !id.is_empty());
        let mut snapshot = result(rpc("doc.get", json!({"name":APP}))?)?;
        let version = snapshot["version"].as_u64().ok_or("missing Core document version")?;
        // Serialize the read/change/persist sequence across TUI processes. A busy
        // lock is retried on the next periodic refresh. Never lock tabs.json itself
        // because an atomic replacement changes the inode.
        fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(directory.join("tabs.lock"))
            .map_err(|e| e.to_string())?;
        let conflict = with_tab_lock(&lock, || {
            let doc = snapshot.get_mut("value").ok_or("missing Core document value")?;
            let folder = info["cwd"].as_str().unwrap_or("");
            let Some((target, space_id)) = target_tab(doc, tab, space, terminal, folder) else {
                return Ok(false);
            };
            let current = match target.get("name") {
                Some(Value::String(name)) => name.as_str(),
                None | Some(Value::Null) => "",
                _ => return Ok(false),
            };
            let path = directory.join("tabs.json");
            let mut records: BTreeMap<String, Value> = match fs::read(&path) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
                Err(e) if e.kind() == ErrorKind::NotFound => BTreeMap::new(),
                Err(e) => return Err(e.to_string()),
            };
            let key = json!([socket.as_os_str().as_encoded_bytes(), tab]).to_string();
            let owner = |name: &str| json!({"space":space_id,"terminal":terminal,"name":name});
            // Even a manual name identical to the proposed title grants no ownership.
            // Forget a displaced name so typing it again cannot re-enable automatic updates.
            if !current.is_empty() && records.get(&key) != Some(&owner(current)) {
                if records.remove(&key).is_some() {
                    save(directory, &records)?;
                }
                return Ok(false);
            }
            if current == title {
                return Ok(false);
            }
            let foreign = result(rpc("doc.get", json!({"name":"ovis-layout"}))?)?;
            if foreign.get("value") != Some(&Value::Null) {
                return Ok(false);
            }
            target["name"] = json!(title);
            let frame = rpc("doc.set", json!({"name":APP,"version":version,"value":doc}))?;
            if frame["error"]["data"]["kind"] == "conflict" {
                return Ok(true);
            }
            result(frame)?;
            records.insert(key, owner(title));
            save(directory, &records)?;
            Ok(false)
        })?;
        if !conflict {
            return Ok(());
        }
    }
    Err("Core document conflict after three attempts".into())
}

/// Release explicitly even if a concurrently spawned process temporarily
/// inherited the file description. Dropping just this descriptor can keep a
/// POSIX advisory lock alive until all inherited descriptors are closed.
fn with_tab_lock<R>(lock: &File, work: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    lock.try_lock().map_err(|e| e.to_string())?;
    let outcome = work();
    let released = lock.unlock().map_err(|e| format!("release tab lock: {e}"));
    outcome.and_then(|value| released.map(|()| value))
}

fn save(directory: &Path, records: &BTreeMap<String, Value>) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, records).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(directory.join("tabs.json")).map_err(|e| e.to_string())?;
    Ok(())
}

// Only follow a single branch. Unknown roots and splits belong to the layout manager.
fn sole_terminal(mut root: &Value) -> Option<&str> {
    loop {
        match root["type"].as_str()? {
            "block" => return root["content"]["terminal"].as_str(),
            "row" | "column" => {
                let [child] = root["children"].as_array()?.as_slice() else {
                    return None;
                };
                root = child;
            }
            _ => return None,
        }
    }
}

fn contains_terminal(root: &Value, terminal: &str) -> bool {
    root["content"]["terminal"] == terminal
        || root["children"]
            .as_array()
            .is_some_and(|children| children.iter().any(|child| contains_terminal(child, terminal)))
}

fn target_tab<'a>(
    doc: &'a mut Value,
    tab: &str,
    space: Option<&str>,
    terminal: &str,
    folder: &str,
) -> Option<(&'a mut Value, String)> {
    if doc.is_null() {
        *doc = json!({"spaces":[]});
    }
    let spaces = doc.get_mut("spaces")?.as_array_mut()?;
    let mut found = None;
    let mut destination = None;
    for (i, candidate) in spaces.iter().enumerate() {
        let id = candidate["id"].as_str()?;
        if space == Some(id) && destination.replace(i).is_some() {
            return None;
        }
        for (j, item) in candidate["tabs"].as_array()?.iter().enumerate() {
            if item["id"].as_str()? == tab {
                if found.is_some() || space.is_some_and(|s| s != id) || sole_terminal(&item["root"]) != Some(terminal) {
                    return None;
                }
                found = Some((i, j, id.to_owned()));
            } else if contains_terminal(&item["root"], terminal) {
                return None;
            }
        }
    }
    if let Some((i, j, id)) = found {
        return Some((&mut spaces[i]["tabs"][j], id));
    }
    let id = space?;
    let index = destination.unwrap_or_else(|| {
        spaces.push(json!({"id":id,"name":"","folder":folder,"tabs":[]}));
        spaces.len() - 1
    });
    let tabs = spaces[index]["tabs"].as_array_mut()?;
    tabs.push(
        json!({"id":tab,"name":"","root":{"type":"row","children":[{"type":"block","content":{"terminal":terminal}}]}}),
    );
    Some((tabs.last_mut()?, id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Core {
        doc: Value,
        version: u64,
        foreign: Value,
        concurrent: Vec<Value>,
        writes: usize,
    }

    impl Core {
        fn refresh(&mut self, directory: &Path, title: &str) -> Result<(), String> {
            sync_with("term", Path::new("core"), title, directory, |method, params| {
                let response = match method {
                    "terminal.get" => {
                        assert_eq!(params["terminal"], "term");
                        json!({"labels":{"herdr.space":"s","herdr.tab":"t"},"cwd":"/repo"})
                    }
                    "doc.get" if params["name"] == APP => json!({"version":self.version,"value":self.doc}),
                    "doc.get" if params["name"] == "ovis-layout" => json!({"value":self.foreign}),
                    "doc.set" => {
                        assert_eq!(params["name"], APP);
                        assert_eq!(params["version"], self.version);
                        self.writes += 1;
                        self.version += 1;
                        if let Some(change) = self.concurrent.pop() {
                            self.doc = change;
                            return Ok(json!({"error":{"data":{"kind":"conflict"}}}));
                        }
                        self.doc = params["value"].clone();
                        json!({"version":self.version})
                    }
                    _ => panic!("unexpected {method} {params}"),
                };
                Ok(json!({"result":response}))
            })
        }
    }

    fn layout(name: &str) -> Value {
        let root = json!({"type":"block","content":{"terminal":"term"}});
        json!({"spaces":[{"id":"s","tabs":[{"id":"t","name":name,"root":root}]}]})
    }

    #[test]
    fn missing_document_creates_one_tab_and_resumes_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = Core::default();
        core.refresh(dir.path(), "repo/first").unwrap();
        assert_eq!(core.doc["spaces"][0]["folder"], "/repo");
        let tab = &core.doc["spaces"][0]["tabs"][0];
        assert_eq!(tab["id"], "t");
        assert_eq!(tab["root"]["children"][0]["content"]["terminal"], "term");
        assert_eq!(tab["name"], "repo/first");
        core.refresh(dir.path(), "repo/first").unwrap();
        core.refresh(dir.path(), "repo/second").unwrap();
        assert_eq!(core.writes, 2);
        assert_eq!(core.doc["spaces"][0]["tabs"][0]["name"], "repo/second");
    }

    #[cfg(unix)]
    #[test]
    fn a_live_duplicate_descriptor_does_not_hold_the_tab_lock_after_sync() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tabs.lock");
        let lock = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let inherited = lock.try_clone().unwrap();
        with_tab_lock(&lock, || Ok(())).unwrap();
        drop(lock);
        let probe = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        probe
            .try_lock()
            .expect("the still-live duplicate cannot retain the lock");
        probe.unlock().unwrap();
        drop(inherited);
    }

    #[test]
    fn matching_manual_title_is_never_adopted_and_clear_opts_back_in() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = Core {
            doc: layout("repo/manual"),
            ..Core::default()
        };
        core.refresh(dir.path(), "repo/manual").unwrap();
        core.refresh(dir.path(), "repo/next").unwrap();
        assert_eq!(core.writes, 0);
        core.doc = layout("");
        core.refresh(dir.path(), "repo/next").unwrap();
        assert_eq!(core.doc["spaces"][0]["tabs"][0]["name"], "repo/next");
        core.doc = layout("manual");
        core.refresh(dir.path(), "repo/new").unwrap();
        core.doc = layout("repo/next");
        core.refresh(dir.path(), "repo/new").unwrap();
        assert_eq!(core.writes, 1);
    }

    #[test]
    fn conflict_preserves_concurrent_edits_and_adds_missing_tab() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = Core {
            concurrent: vec![json!({"spaces":[{"id":"s","name":"kept","tabs":[]}],"theme":"dark"})],
            ..Core::default()
        };
        core.refresh(dir.path(), "repo/task").unwrap();
        assert_eq!(core.writes, 2);
        assert_eq!(core.doc["theme"], "dark");
        assert_eq!(core.doc["spaces"][0]["name"], "kept");
        assert_eq!(core.doc["spaces"][0]["tabs"][0]["name"], "repo/task");
    }

    #[test]
    fn conflict_with_manual_rename_stops_and_repeated_conflicts_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = Core {
            concurrent: vec![layout("manual")],
            ..Core::default()
        };
        core.refresh(dir.path(), "repo/task").unwrap();
        assert_eq!(core.writes, 1);
        assert_eq!(core.doc, layout("manual"));
        core.doc = layout("");
        core.concurrent = vec![layout(""); 4];
        assert!(core.refresh(dir.path(), "repo/task").is_err());
        assert_eq!(core.writes, 4);
    }

    #[test]
    fn foreign_layout_split_and_stale_labels_prevent_writes() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = Core {
            foreign: json!({}),
            ..Core::default()
        };
        core.refresh(dir.path(), "repo/task").unwrap();
        core.doc = layout("");
        core.refresh(dir.path(), "repo/task").unwrap();
        core.foreign = Value::Null;
        let other = json!({"type":"block","content":{"terminal":"other"}});
        let own = core.doc["spaces"][0]["tabs"][0]["root"].clone();
        core.doc["spaces"][0]["tabs"][0]["root"] = json!({"type":"row","children":[own,other]});
        core.refresh(dir.path(), "repo/task").unwrap();
        core.doc["spaces"][0]["tabs"][0]["id"] = json!("moved");
        core.refresh(dir.path(), "repo/task").unwrap();
        core.doc = layout("");
        core.doc["spaces"][0]["tabs"][0]["root"] = other;
        core.refresh(dir.path(), "repo/task").unwrap();
        assert_eq!(core.writes, 0);
    }
}
