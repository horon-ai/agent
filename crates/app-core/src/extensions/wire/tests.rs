//! Contracts of the bounded extension wire.
//!
//! Each test names one observable failure mode from the issue: a refused
//! handshake, a frame past the cap, an unterminated or non-UTF-8 frame, an
//! unregistered or duplicate answer id, a deadline, a cancellation and a
//! shutdown. Most drive a real byte stream against a peer task that reads and
//! writes frames exactly as a child would; the last one runs the same framing
//! over a real child process's stdin and stdout.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use horon_agent_extension_types::wire::{
    Capability, CapabilitySet, CommandInvokeParams, HOST_PROTOCOL_RANGE, HandshakeError, HostExpectation,
    InitializeParams, InitializeResult, Negotiated, ObserverParams, ProtocolRange, ProtocolVersion, RpcError,
    ToolCallParams, WireFrame, WireMethod, WireRequest, WireResponse,
};
use horon_agent_extension_types::{ObserverEvent, PackageKind};
use serde_json::Value;
use tokio::io::DuplexStream;
use tokio::task::JoinHandle;

use super::*;

/// A declaration digest of the right shape. The wire only compares it.
const DIGEST: &str = "3f2c1a9d0b7e4c58a1d2e3f4051728394a5b6c7d8e9f00112233445566778899";

fn limits() -> WireLimits {
    WireLimits {
        max_frame_bytes: 4096,
        max_pending_requests: 4,
        max_queued_frames: 8,
        reply_deadline: Duration::from_millis(300),
        read_deadline: Duration::from_millis(300),
        write_deadline: Duration::from_millis(300),
    }
}

fn capabilities(selected: &[Capability]) -> CapabilitySet {
    CapabilitySet::new(selected.iter().copied())
}

fn every_capability() -> CapabilitySet {
    CapabilitySet::new(Capability::ALL)
}

/// The installation record every handshake is compared against. The kind is
/// part of the record because both package kinds travel the same handshake.
struct Record {
    kind: PackageKind,
    capabilities: CapabilitySet,
}

impl Record {
    fn extension(declared: &[Capability]) -> Self {
        Self {
            kind: PackageKind::Extension,
            capabilities: capabilities(declared),
        }
    }

    fn expectation(&self) -> HostExpectation<'_> {
        HostExpectation {
            // The range this host build implements, from the shared contract.
            protocol: HOST_PROTOCOL_RANGE,
            capabilities: &self.capabilities,
            declared: &self.capabilities,
            kind: self.kind,
            package_id: "sample",
            declaration_digest: DIGEST,
        }
    }
}

fn initialize_params(offered: &[Capability]) -> InitializeParams {
    initialize_params_for(PackageKind::Extension, offered)
}

fn initialize_params_for(kind: PackageKind, offered: &[Capability]) -> InitializeParams {
    InitializeParams {
        protocol: HOST_PROTOCOL_RANGE,
        capabilities: capabilities(offered),
        package_id: "sample".to_string(),
        kind,
    }
}

fn initialize_result(offered: &[Capability], protocol: ProtocolRange, digest: &str) -> InitializeResult {
    InitializeResult {
        protocol,
        capabilities: capabilities(offered),
        declaration_digest: digest.to_string(),
    }
}

fn accepted(offered: &[Capability]) -> InitializeResult {
    initialize_result(offered, ProtocolRange::exactly(ProtocolVersion::new(1, 0)), DIGEST)
}

/// What a peer does with one request.
#[derive(Debug)]
enum PeerAction {
    /// Write this frame back.
    Reply(WireResponse),
    /// Answer nothing and keep reading, which is how a child stalls a request.
    Silent,
    /// Stop reading; the stream ends.
    Stop,
}

/// Answer `initialize` with `body` and stay silent otherwise, so a follow-up
/// request waits until its deadline or cancellation.
fn answering(body: InitializeResult) -> impl FnMut(&WireRequest) -> PeerAction {
    move |request| match request.method {
        WireMethod::Initialize => PeerAction::Reply(WireResponse::reply(
            request.id,
            serde_json::to_value(&body).expect("initialize result serializes"),
        )),
        _ => PeerAction::Silent,
    }
}

/// Drive one peer over `stream`, writing each answer under the same deadline
/// the host uses.
fn spawn_peer(
    stream: DuplexStream,
    limits: WireLimits,
    mut answer: impl FnMut(&WireRequest) -> PeerAction + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = FrameReader::new(read, limits);
        while let Ok(Some(frame)) = reader.next().await {
            let request = match frame {
                WireFrame::Request(request) => request,
                _ => break,
            };
            match answer(&request) {
                PeerAction::Reply(frame) => {
                    if write_frame(&mut write, &frame, limits.write_deadline).await.is_err() {
                        break;
                    }
                }
                PeerAction::Silent => {}
                PeerAction::Stop => break,
            }
        }
    })
}

fn connected(limits: WireLimits) -> (Arc<ExtensionWire>, DuplexStream) {
    let (host, peer) = tokio::io::duplex(64 * 1024);
    (host_with_reader(host, limits), peer)
}

fn host_with_reader(host: DuplexStream, limits: WireLimits) -> Arc<ExtensionWire> {
    let (read, write) = tokio::io::split(host);
    let wire = Arc::new(ExtensionWire::new(write, limits));
    let reader_wire = Arc::downgrade(&wire);
    tokio::spawn(async move {
        let mut reader = FrameReader::new(read, limits);
        while let Ok(Some(frame)) = reader.next().await {
            let Some(wire) = reader_wire.upgrade() else {
                return;
            };
            wire.dispatch(frame)
                .expect("the peer sends a response to a waiting request");
        }
    });
    wire
}

async fn handshake(wire: &ExtensionWire, record: &Record, offered: &[Capability]) -> Result<Negotiated, WireError> {
    wire.initialize(initialize_params(offered), &record.expectation()).await
}

/// A peer that records every request id it sees and answers the tool and
/// command methods.
fn echoing_peer(
    stream: DuplexStream,
    limits: WireLimits,
    seen: Arc<Mutex<Vec<u64>>>,
    declared: CapabilitySet,
) -> JoinHandle<()> {
    spawn_peer(stream, limits, move |request| {
        let mut seen = seen.lock().expect("request log");
        seen.push(request.id);
        drop(seen);
        let reply = match request.method {
            WireMethod::Initialize => {
                serde_json::to_value(accepted(&declared.iter().collect::<Vec<_>>())).expect("serializes")
            }
            WireMethod::ToolCall => {
                let params = request.parse_params::<ToolCallParams>().expect("tool call parameters");
                serde_json::json!({"tool": params.tool, "arguments": params.arguments})
            }
            WireMethod::CommandInvoke => {
                let params = request
                    .parse_params::<CommandInvokeParams>()
                    .expect("command invoke parameters");
                serde_json::json!({"command": params.command})
            }
            // A child exiting on `shutdown` without answering is allowed.
            WireMethod::Shutdown => return PeerAction::Stop,
            WireMethod::Cancel | WireMethod::ObserverNotify => {
                return PeerAction::Reply(WireResponse::fail(
                    request.id,
                    RpcError::method_not_found("not answered here"),
                ));
            }
        };
        PeerAction::Reply(WireResponse::reply(request.id, reply))
    })
}

#[tokio::test]
async fn handshake_rejects_a_capability_the_manifest_never_declared() {
    let limits = limits();
    let (wire, peer) = connected(limits);
    let record = Record::extension(&[Capability::ToolCall]);
    spawn_peer(
        peer,
        limits,
        answering(initialize_result(
            &[Capability::ToolCall, Capability::CommandInvoke],
            ProtocolRange::exactly(ProtocolVersion::new(1, 0)),
            DIGEST,
        )),
    );
    let error = handshake(&wire, &record, &[Capability::ToolCall, Capability::CommandInvoke])
        .await
        .expect_err("a capability the manifest never declared must be refused");
    assert_eq!(
        error,
        WireError::Handshake(HandshakeError::CapabilityNotDeclared(Capability::CommandInvoke))
    );
}

#[tokio::test]
async fn tool_calls_and_commands_answer_over_a_real_stream() {
    let limits = limits();
    let (wire, peer) = connected(limits);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let declared = every_capability();
    echoing_peer(peer, limits, Arc::clone(&seen), declared.clone());

    // Every capability the wire defines, so the test covers `Capability::ALL`.
    let record = Record::extension(&Capability::ALL);
    handshake(&wire, &record, &Capability::ALL)
        .await
        .expect("handshake settles");

    let called: Value = wire
        .request(
            WireMethod::ToolCall,
            Some(serde_json::json!({"tool": "sample__echo", "arguments": {"text": "hi"}})),
        )
        .await
        .expect("tool/call answers over the stream");
    assert_eq!(called["tool"], "sample__echo");
    assert_eq!(called["arguments"]["text"], "hi");

    let invoked: Value = wire
        .request(
            WireMethod::CommandInvoke,
            Some(serde_json::json!({"command": "sample:hello"})),
        )
        .await
        .expect("command/invoke answers over the stream");
    assert_eq!(invoked["command"], "sample:hello");

    let ids = seen.lock().expect("request log").clone();
    assert_eq!(ids.len(), 3, "initialize plus two calls");
    assert!(
        ids.windows(2).all(|pair| pair[0] < pair[1]),
        "ids only increase: {ids:?}"
    );
    wire.notify(ObserverParams {
        event: ObserverEvent::TurnEnd,
        metadata: Value::Null,
    })
    .expect("observer/notify only has to reach the wire");
}
