//! The one runtime for model requests made outside the process's own runtime.
//!
//! Every provider shares one HTTP connection pool, and a connection is driven
//! by the runtime that opened it. A connection opened on a runtime that then
//! parks or ends takes with it every request another session sends over it: the
//! answer stops in the middle and never ends. So a thread that has to block on
//! a request blocks on this runtime, which lives as long as the process.

use std::sync::OnceLock;
use tokio::runtime::{Builder, Handle, Runtime};

/// The runtime, started on the first call.
pub fn handle() -> Result<&'static Handle, String> {
    static RUNTIME: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("off-runtime")
                .enable_all()
                .build()
        })
        .as_ref()
        .map(Runtime::handle)
        .map_err(|error| format!("runtime could not start: {error}"))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Duration;

    /// Answers every request on one kept-alive connection. The second half of
    /// an answer comes later, so whoever drives the connection must still run.
    fn serve(listener: std::net::TcpListener) {
        let (mut stream, _) = listener.accept().expect("a connection");
        let mut buffer = [0; 4096];
        while stream.read(&mut buffer).is_ok_and(|read| read > 0) {
            let head = b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nab";
            if stream.write_all(head).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
            if stream.write_all(b"cd").is_err() {
                return;
            }
        }
    }

    #[tokio::test]
    async fn a_connection_opened_here_still_serves_the_other_runtimes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || serve(listener));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        async fn ask(client: reqwest::Client, url: String) -> String {
            client.get(url).send().await.unwrap().text().await.unwrap()
        }

        let first = ask(client.clone(), url.clone());
        let first = std::thread::spawn(move || super::handle().unwrap().block_on(first));
        assert_eq!(first.join().unwrap(), "abcd");
        // The server takes one connection, so an answer comes over the same one.
        // The client may still be putting it back when the next request starts;
        // that request waits on a new connection for ever, and another one works.
        for _ in 0..20 {
            let next = ask(client.clone(), url.clone());
            if let Ok(answer) = tokio::time::timeout(Duration::from_secs(1), next).await {
                assert_eq!(answer, "abcd");
                return;
            }
        }
        panic!("no answer came over the kept connection");
    }
}
