//! The bridge must end with the terminal that started it (#429).
//!
//! It used to accept forever: the first bridge a terminal started kept the
//! socket path through its client quitting and its terminal closing, and the
//! single-instance lock made it the survivor of every later launch, so after an
//! upgrade the operator's next client reconnected to the previous release's
//! executable. These tests drive the lifecycle with a test-sized idle window
//! and an injected parent, which is the same seam the write deadline uses.
use super::*;
use std::time::Duration;

/// A socket path unique to this process and iteration, short enough for the
/// 104-byte Unix socket limit macOS enforces.
fn socket_path(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horon-bridge-life-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000_000
    ));
    std::fs::create_dir_all(&root).unwrap();
    root.join("api.sock")
}

/// Connect once the bridge is listening. A spawn that has not reached `bind`
/// yet refuses the connection, so this retries instead of racing it.
async fn connect_when_listening(api_socket: &std::path::Path) -> Stream {
    for _ in 0..200 {
        if let Ok(stream) = Stream::connect(api_socket).await {
            return stream;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the bridge never listened on {}", api_socket.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_bridge_exits_on_the_lock_while_the_first_serves() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let api_socket = socket_path("lock");
        let legacy_socket = api_socket.with_file_name("legacy.sock");
        let first = tokio::spawn(run_bridge_with_lifecycle(
            api_socket.clone(),
            legacy_socket.clone(),
            writer::WRITE_STALL_DEADLINE,
            Duration::from_secs(60),
            None,
        ));
        let client = connect_when_listening(&api_socket).await;

        // The spawn a second client makes while the first bridge is live: it
        // must lose to the single-owner lock, not unlink the socket the live
        // client is using.
        let second = tokio::time::timeout(
            Duration::from_secs(5),
            run_bridge_with_lifecycle(
                api_socket.clone(),
                legacy_socket,
                writer::WRITE_STALL_DEADLINE,
                Duration::from_secs(60),
                None,
            ),
        )
        .await
        .expect("the second bridge exited instead of serving");
        second.expect("the losing bridge reports success");
        assert!(!first.is_finished(), "the live bridge must keep serving");

        drop(client);
        first.abort();
    })
    .await
    .expect("the lifecycle test timed out");
}
