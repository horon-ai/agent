//! Local Herdr naming. File and socket operations run outside the UI and SDK threads.
mod area;
mod store;
mod tab;

use crate::herdr::Host;
use crate::sdk_bridge::Command;
use horon_agent_sdk::api::ApiEvent;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use store::Store;

struct Target {
    terminal: String,
    socket: Option<PathBuf>,
    store: Store,
}
fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}
fn core_socket() -> Option<PathBuf> {
    let session = env("HC_SESSION").unwrap_or_else(|| "default".into());
    store::key(&session)?;
    env("HC_TERMINAL_SOCKET")
        .or_else(|| env("HC_SOCKET"))
        .map(PathBuf::from)
        .or_else(|| {
            env("XDG_RUNTIME_DIR")
                .map(|d| PathBuf::from(d).join("herdr-core").join(format!("{session}.sock")))
                .filter(|p| p.exists())
        })
        .or_else(|| {
            Some(
                PathBuf::from(env("HOME")?)
                    .join(".local/state/herdr-core")
                    .join(session)
                    .join("default.sock"),
            )
        })
}

enum Update {
    Attach(String, Option<PathBuf>, Option<String>),
    Prompt(String),
    Tool(String, String),
    Done,
    Rename(String),
    Stop,
}

#[derive(Default)]
struct Calls(HashMap<String, (String, String)>);
impl Calls {
    fn observe(&mut self, session: &str, event: &ApiEvent) -> Option<Update> {
        match event {
            ApiEvent::ToolStart {
                session_id,
                call_id,
                name,
                ..
            } if session_id == session && !call_id.is_empty() && self.0.len() < 64 => {
                self.0.insert(call_id.clone(), (name.clone(), String::new()));
            }
            ApiEvent::ToolInputDelta {
                session_id,
                call_id,
                delta,
            } if session_id == session => {
                let (_, input) = self.0.get_mut(call_id)?;
                if input.len() + delta.len() > 128 * 1024 {
                    self.0.remove(call_id);
                } else {
                    input.push_str(delta);
                }
            }
            ApiEvent::ToolExec {
                session_id,
                call_id,
                name,
            }
            | ApiEvent::ToolDone {
                session_id,
                call_id,
                name,
                ..
            } if session_id == session => {
                let (tool, input) = self.0.remove(call_id)?;
                if tool == *name {
                    return Some(Update::Tool(tool, input));
                }
            }
            ApiEvent::SessionRenamed {
                session_id,
                display_title,
                ..
            } if session_id == session => return Some(Update::Rename(display_title.clone())),
            ApiEvent::TurnDone { session_id, .. } if session_id == session => {
                self.0.clear();
                return Some(Update::Done);
            }
            _ => {}
        }
        None
    }
}

pub(crate) struct Plugin {
    session: String,
    calls: Calls,
    tx: Sender<Update>,
    stopped: Receiver<()>,
}
impl Plugin {
    pub fn start(commands: Sender<Command>, id: &str, cwd: Option<&str>) -> Option<Self> {
        let (terminal, socket) = match Host::detect(env)? {
            Host::Core => (env("HC_TERMINAL_ID")?, core_socket()),
            // Original Herdr lacks a versioned tab write. Its native window
            // title follows the session without racing a manual tab rename.
            Host::Pane { id, .. } => (format!("pane-{}", id.replace(':', "-")), None),
        };
        let store = Store::new(horon_agent_sdk::user_horon_agent_home().join("herdr-plugin"), &terminal)?;
        let target = Target {
            terminal,
            socket,
            store,
        };
        let (tx, rx) = mpsc::channel();
        let (end, stopped) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("herdr-plugin".into())
            .spawn(move || {
                run(&target, &commands, rx);
                if let Err(e) = target.store.clear() {
                    eprintln!("horon-tui: Herdr area cleanup: {e}");
                }
                drop(end);
            })
            .ok()?;
        let mut plugin = Self {
            session: String::new(),
            calls: Calls::default(),
            tx,
            stopped,
        };
        plugin.attach(id, cwd, None);
        Some(plugin)
    }
    pub fn attach(&mut self, id: &str, cwd: Option<&str>, title: Option<String>) {
        self.session = id.into();
        self.calls = Calls::default();
        drop(self.tx.send(Update::Attach(id.into(), cwd.map(PathBuf::from), title)));
    }
    pub fn prompt(&self, id: &str, text: String) {
        if self.session == id {
            drop(self.tx.send(Update::Prompt(text)));
        }
    }
    pub fn event(&mut self, event: &ApiEvent) {
        if let Some(update) = self.calls.observe(&self.session, event) {
            drop(self.tx.send(update));
        }
    }
}
impl Drop for Plugin {
    fn drop(&mut self) {
        drop(self.tx.send(Update::Stop));
        if matches!(
            self.stopped.recv_timeout(Duration::from_millis(400)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            eprintln!("horon-tui: Herdr cleanup timed out");
        }
    }
}

struct Session {
    id: String,
    cwd: PathBuf,
    area: area::Area,
    locked: Option<PathBuf>,
    prompt: Option<String>,
    title: Option<String>,
}
impl Session {
    fn apply(&mut self, update: Update, store: &Store, commands: &Sender<Command>) {
        let done = matches!(update, Update::Done);
        match update {
            Update::Prompt(text) if self.title.is_none() || self.locked.is_none() => {
                self.area.prompt(&text);
                if self.title.is_none() && self.prompt.is_none() {
                    self.prompt = Some(text);
                }
            }
            Update::Tool(name, input) if self.locked.is_none() => {
                let Ok(value) = serde_json::from_str(&input) else {
                    return;
                };
                self.area.tool(&name, &value);
            }
            Update::Rename(title) => {
                self.title = Some(title);
                self.prompt = None;
            }
            Update::Done => {}
            _ => return,
        }
        let picked = self.locked.clone().or_else(|| self.area.pick());
        if self.locked.is_none()
            && let Some(path) = &picked
            && let Ok(area) = store.publish(&self.id, path, true)
        {
            self.locked = Some(area);
        }
        // The daemon accepts metadata edits only after the turn has settled.
        if done
            && let Some(text) = self.prompt.take()
            && let Some(title) = area::title(self.locked.as_ref().unwrap_or(&self.cwd), &text)
        {
            drop(commands.send(Command::InitialTitle {
                session_id: self.id.clone(),
                title,
            }));
        }
    }
}
fn run(target: &Target, commands: &Sender<Command>, rx: Receiver<Update>) {
    let mut state: Option<Session> = None;
    let mut refresh = false;
    loop {
        let update = match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Update::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                refresh = true;
                None
            }
            Ok(update) => Some(update),
        };
        if let Some(update) = update {
            match update {
                Update::Attach(id, cwd, title) => {
                    state = None;
                    if let Err(e) = target.store.clear() {
                        eprintln!("horon-tui: Herdr area: {e}");
                    }
                    let Some(cwd) = cwd.filter(|p| p.is_absolute()) else {
                        continue;
                    };
                    let locked = target.store.restore(&id);
                    if let Err(e) = target.store.publish(&id, locked.as_ref().unwrap_or(&cwd), false) {
                        eprintln!("horon-tui: Herdr area: {e}");
                    }
                    state = Some(Session {
                        id,
                        area: area::Area::new(&cwd),
                        cwd,
                        locked,
                        prompt: None,
                        title,
                    });
                    refresh = true;
                }
                update => {
                    if let Some(session) = &mut state {
                        refresh |= matches!(update, Update::Rename(_));
                        session.apply(update, &target.store, commands);
                    }
                }
            }
        }
        if refresh
            && let Some(title) = state.as_ref().and_then(|s| s.title.as_deref())
            && let Some(socket) = &target.socket
        {
            refresh = false;
            // A missing host or busy document is retried at the next refresh.
            if tab::sync(&target.terminal, socket, title, &target.store.directory).is_err() {
                continue;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interleaved_fragments_stay_with_their_session_and_call() {
        let mut calls = Calls::default();
        for id in ["a", "b", ""] {
            calls.observe(
                "s",
                &ApiEvent::ToolStart {
                    session_id: "s".into(),
                    call_id: id.into(),
                    name: "read".into(),
                },
            );
        }
        for (s, id, d) in [
            ("s", "a", "{\"path\":"),
            ("s", "b", "{}"),
            ("x", "a", "bad"),
            ("s", "a", "\"one\"}"),
        ] {
            calls.observe(
                "s",
                &ApiEvent::ToolInputDelta {
                    session_id: s.into(),
                    call_id: id.into(),
                    delta: d.into(),
                },
            );
        }
        let exec = |id: &str| ApiEvent::ToolExec {
            session_id: "s".into(),
            call_id: id.into(),
            name: "read".into(),
        };
        assert!(calls.observe("s", &exec("")).is_none());
        assert!(matches!(calls.observe("s",&exec("a")),Some(Update::Tool(_,v)) if v==r#"{"path":"one"}"#));
        assert!(calls.observe("x", &exec("b")).is_none());
        assert!(matches!(calls.observe("s",&exec("b")),Some(Update::Tool(_,v)) if v=="{}"));
    }
}
