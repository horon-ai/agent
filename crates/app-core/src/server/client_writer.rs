use crate::protocol::{ServerEvent, encode_event};
use anyhow::Result;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

pub(super) async fn write_direct_event(
    writer: &Arc<Mutex<crate::transport::WriteHalf>>,
    event: &ServerEvent,
) -> Result<()> {
    let json = encode_event(event);
    let mut w = writer.lock().await;
    w.write_all(json.as_bytes()).await?;
    Ok(())
}

/// The answer to a line that is no request. It carries the id the line has, or
/// `0` when it has none, so a caller that waits for that id gets its refusal.
pub(super) fn undecodable_request(line: &str, error: &serde_json::Error) -> ServerEvent {
    #[derive(serde::Deserialize)]
    struct Envelope {
        id: u64,
    }
    ServerEvent::Error {
        id: serde_json::from_str::<Envelope>(line).map_or(0, |envelope| envelope.id),
        message: format!("Invalid request: {error}"),
        retry_after_secs: None,
    }
}
