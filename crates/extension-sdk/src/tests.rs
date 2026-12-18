//! Contracts of the author SDK: the declaration, the handshake, dispatch,
//! cancellation and the stdout stream.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use horon_agent_extension_types::wire::{
    Capability, CapabilitySet, InitializeParams, ProtocolRange, RpcError, WireFrame, WireMethod, WireNotification,
    WireRequest, WireResponse, encode_frame, parse_frame,
};
use horon_agent_extension_types::{ObserverEvent, PackageKind};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::{CANCELLED, Context, Declaration, Extension, PROTOCOL_RANGE, ServeError, serve};

const MANIFEST: &str = r#"schema_version = 1
id = "hello"
version = "0.1.0"
name = "Hello"
protocol = "1.0"
events = ["turn.start", "turn.end"]

[targets]
aarch64-apple-darwin = "bin/child"

[[tools]]
name = "greet"
description = "Greet one name."
input_schema = { type = "object" }

[[tools]]
name = "wait"
description = "Wait until the host cancels."
input_schema = { type = "object" }

[[commands]]
name = "hello"
description = "Say hello."
"#;

const TOOLS: [&str; 2] = ["greet", "wait"];
const COMMANDS: [&str; 1] = ["hello"];
const EVENTS: [ObserverEvent; 2] = [ObserverEvent::TurnStart, ObserverEvent::TurnEnd];

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn extension() -> Self {
        let temp = tempfile::tempdir().expect("a temporary directory");
        let root = temp.path().to_path_buf();
        std::fs::write(root.join("extension.toml"), MANIFEST).expect("the declaration");
        Self { _temp: temp, root }
    }

    fn declaration(&self) -> Declaration {
        Declaration::load(&self.root).expect("the declaration loads")
    }
}

struct TestExtension {
    tools: &'static [&'static str],
    commands: &'static [&'static str],
    events: &'static [ObserverEvent],
    seen: Arc<Mutex<Vec<ObserverEvent>>>,
}

impl TestExtension {
    fn new() -> Self {
        Self {
            tools: &TOOLS,
            commands: &COMMANDS,
            events: &EVENTS,
            seen: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl Extension for TestExtension {
    fn tools(&self) -> &'static [&'static str] {
        self.tools
    }

    fn commands(&self) -> &'static [&'static str] {
        self.commands
    }

    fn events(&self) -> &'static [ObserverEvent] {
        self.events
    }

    fn call_tool(&self, name: &str, arguments: &Value, context: &mut Context<'_>) -> Result<Value, RpcError> {
        match name {
            "greet" => {
                let who = arguments.get("name").and_then(Value::as_str).unwrap_or("world");
                Ok(json!({ "greeting": format!("hello, {who}") }))
            }
            "wait" => {
                // Stands in for a long call: it stops as soon as the host cancels.
                let deadline = Instant::now() + Duration::from_secs(3);
                while !context.is_cancelled() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(RpcError {
                    code: CANCELLED,
                    message: "the host cancelled this call".to_owned(),
                    data: None,
                })
            }
            other => Err(RpcError::method_not_found(other)),
        }
    }

    fn invoke_command(&self, name: &str, arguments: &Value, _context: &mut Context<'_>) -> Result<Value, RpcError> {
        if name != "hello" {
            return Err(RpcError::method_not_found(name));
        }
        Ok(json!({ "command": "hello", "arguments": arguments }))
    }

    fn observe(&self, event: ObserverEvent, metadata: &Value, context: &mut Context<'_>) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(event);
        }
        context.notify(event, metadata.clone());
    }
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let mut sink = self.0.lock().expect("the sink");
        sink.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A live host's write half: frames arrive from the test and the stream only
/// ends after the test drops the sender, so an end of input cannot race the
/// answers the server is still writing.
struct Feed {
    receiver: Receiver<Vec<u8>>,
    current: Vec<u8>,
    offset: usize,
}

impl Feed {
    fn new(receiver: Receiver<Vec<u8>>) -> Self {
        Self {
            receiver,
            current: Vec::new(),
            offset: 0,
        }
    }
}

impl Read for Feed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        while self.offset >= self.current.len() {
            match self.receiver.recv() {
                Ok(chunk) => {
                    self.current = chunk;
                    self.offset = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let available = &self.current[self.offset..];
        let take = available.len().min(buffer.len());
        buffer[..take].copy_from_slice(&available[..take]);
        self.offset += take;
        Ok(take)
    }
}

fn run(extension: TestExtension, declaration: Declaration, input: Vec<u8>) -> (Result<(), ServeError>, Vec<u8>) {
    let (sender, receiver) = mpsc::channel();
    let sink = Arc::new(Mutex::new(Vec::new()));
    let output = Sink(Arc::clone(&sink));
    // Queue the frames before the server starts. A server that refuses at once
    // (an empty input, a bad declaration) ends and drops its receiver, so a send
    // issued after the spawn races that shutdown and fails with `SendError`.
    sender.send(input).expect("the frames reach the server");
    let worker = thread::spawn(move || serve(extension, declaration, Feed::new(receiver), output));
    let result = worker.join().expect("the server thread");
    // Dropping the sender is the host closing its write half, which happens
    // after it read every answer.
    drop(sender);
    let bytes = sink.lock().expect("the sink").clone();
    (result, bytes)
}

fn frames(bytes: &[u8]) -> Vec<WireFrame> {
    let mut parsed = Vec::new();
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        assert!(line.ends_with(b"\n"), "every stdout line ends with its newline");
        parsed.push(parse_frame(line).expect("every stdout line is a frame"));
    }
    parsed
}

fn responses(bytes: &[u8]) -> Vec<WireResponse> {
    frames(bytes)
        .into_iter()
        .filter_map(|frame| match frame {
            WireFrame::Response(response) => Some(response),
            WireFrame::Request(_) | WireFrame::Notification(_) => None,
        })
        .collect()
}

fn ids(responses: &[WireResponse]) -> Vec<u64> {
    responses.iter().map(|response| response.id).collect()
}

fn capabilities() -> Vec<Capability> {
    vec![
        Capability::ToolCall,
        Capability::CommandInvoke,
        Capability::ObserverNotify,
    ]
}

fn initialize_input(id: u64, protocol: ProtocolRange, kind: PackageKind) -> Vec<u8> {
    let params = InitializeParams {
        protocol,
        capabilities: CapabilitySet::new(capabilities()),
        package_id: "hello".to_owned(),
        kind,
    };
    encode_frame(&WireRequest::new(
        id,
        WireMethod::Initialize,
        Some(serde_json::to_value(params).expect("initialize params")),
    ))
    .expect("encode a frame")
}

fn request_input(id: u64, method: WireMethod, params: Value) -> Vec<u8> {
    encode_frame(&WireRequest::new(id, method, Some(params))).expect("encode a frame")
}

fn notification_input(method: WireMethod, params: Value) -> Vec<u8> {
    encode_frame(&WireNotification::new(method, Some(params))).expect("encode a frame")
}

#[test]
fn a_cancelled_call_answers_nothing() {
    let fixture = Fixture::extension();
    let declaration = fixture.declaration();
    let mut input = initialize_input(1, PROTOCOL_RANGE, PackageKind::Extension);
    input.extend(request_input(
        2,
        WireMethod::ToolCall,
        json!({ "tool": "wait", "arguments": {} }),
    ));
    input.extend(notification_input(WireMethod::Cancel, json!({ "request_id": 2 })));
    input.extend(request_input(
        3,
        WireMethod::ToolCall,
        json!({ "tool": "greet", "arguments": { "name": "Ada" } }),
    ));
    input.extend(request_input(4, WireMethod::Shutdown, Value::Null));
    let (result, bytes) = run(TestExtension::new(), declaration, input);
    assert!(result.is_ok(), "{result:?}");
    let responses = responses(&bytes);
    assert_eq!(ids(&responses), vec![1, 3, 4]);
    assert_eq!(responses[1].result, Some(json!({ "greeting": "hello, Ada" })));
}
