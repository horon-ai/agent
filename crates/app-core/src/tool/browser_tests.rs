//! What a call means, and a whole session with an installed browser.

use super::*;
use crate::tool::ToolExecutionMode;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

fn context(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_owned(),
        message_id: "browser-test".to_owned(),
        tool_call_id: "call".to_owned(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

async fn call(ctx: &ToolContext, input: Value) -> String {
    match BrowserTool.execute(input, ctx.clone()).await {
        Ok(output) => output.output,
        Err(error) => format!("refused: {error:#}"),
    }
}

#[test]
fn an_address_is_what_a_person_means() {
    let ctx = context("browser-address");
    let means = |wanted: &str| address(wanted, &ctx).unwrap_or_else(|error| format!("refused: {error}"));
    for (wanted, url) in [
        ("localhost:3000/a?b=1", "http://localhost:3000/a?b=1"),
        ("127.0.0.1", "http://127.0.0.1"),
        ("[::1]:8080", "http://[::1]:8080"),
        ("app.localhost", "http://app.localhost"),
        ("example.com/docs", "https://example.com/docs"),
        (" https://example.com ", "https://example.com"),
        ("about:blank", "about:blank"),
    ] {
        assert_eq!(means(wanted), url, "{wanted:?}");
    }
    for wrong in [
        "",
        "http://",
        "https://",
        "http://bad host/",
        "HTTP://bad host/",
        "bad host/path",
        "example.com:99999",
        "[::1",
        "javascript:alert(1)",
        "data:text/html,x",
        "chrome://settings",
        "file:///tmp/%2e%2e/a",
        "ftp://example.com",
    ] {
        assert!(means(wrong).starts_with("refused: "), "{wrong:?}: {}", means(wrong));
    }
}

#[test]
fn file_url_refuses_fifo_without_blocking() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fifo = temp.path().join("pipe.fifo");
    if !std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        return;
    }
    let ctx = context("browser-fifo");
    let url = format!("file://{}", fifo.display());
    let err = address(&url, &ctx).expect_err("file:// FIFO must be refused");
    assert!(err.to_string().contains("named pipe"), "{err}");
}

#[test]
fn a_page_seen_before_is_told_by_its_changes() {
    let before = "# Cart\nbutton \"Add\" [e1]\ntext \"One\"\nEmpty";
    let now = "# Cart\nbutton \"Add\" [e1]\ntext \"One\"\n1 item\nbutton \"Pay\" [e2]";
    let changed = changes(before, now).expect("a few lines");
    assert_eq!(changed, "- Empty\n+ 1 item\n+ button \"Pay\" [e2]");
    assert_eq!(changes(now, now).as_deref(), Some(""));
    // Where little stayed, the page itself is the shorter answer.
    let other = "a line that was not there before\n".repeat(20);
    assert_eq!(changes(now, &other), None);
    assert_eq!(changes("", now), None);
}

#[test]
fn only_looking_is_read_only() {
    let effects = |action: &str| BrowserTool.effects_for_input(&json!({"action": action}));
    for looking in ["look", "wait", "screenshot", "messages"] {
        assert!(effects(looking).parallel_safe(), "{looking}");
    }
    for acting in [
        "open", "click", "type", "press", "select", "evaluate", "back", "close", "unknown",
    ] {
        assert!(effects(acting).processes() && effects(acting).networks(), "{acting}");
    }
}

#[tokio::test]
async fn nothing_can_be_done_before_a_page_is_open() {
    let ctx = context("browser-none");
    let told = call(&ctx, json!({"action": "click", "target": "e1"})).await;
    assert_eq!(told, "refused: no page is open; begin with action open");
}

#[tokio::test]
async fn invalid_arguments_surface_serde_detail_in_display_error() {
    let ctx = context("browser-bad-args");
    let err = BrowserTool
        .execute(json!({"action": "bogus"}), ctx)
        .await
        .expect_err("unknown action variant must fail");
    let display = err.to_string();
    assert!(
        display.contains("invalid browser arguments") && display.contains("bogus"),
        "Display error must keep serde detail for the model: {display}"
    );
}

const SHOP: &str = "<!doctype html><title>Shop</title><h1>Shop</h1>\
<label>Coupon <input id=coupon onkeydown=\"if (event.key === 'Enter') total.textContent = 'With ' + this.value\"></label>\
<button onclick=\"total.textContent = '1 item'; console.error('stock is low')\">Add</button><p id=total>Empty</p>";

async fn shop() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address").to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            while matches!(stream.read_line(&mut line).await, Ok(1..)) && !line.ends_with("\r\n\r\n") {}
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n";
            let answer = format!("{head}Content-Length: {}\r\n\r\n{SHOP}", SHOP.len());
            drop(stream.write_all(answer.as_bytes()).await);
        }
    });
    address
}

/// The CI step that sets the variable runs where a browser is installed.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_shown_once_and_then_only_its_changes() {
    if std::env::var_os("HORON_TEST_BROWSER").is_none() {
        eprintln!("skipped: HORON_TEST_BROWSER is not set");
        return;
    }
    let ctx = context("browser-shop");
    let shop = shop().await;
    let told = call(&ctx, json!({"action": "open", "url": shop, "size": "800x600"})).await;
    assert_eq!(
        told,
        format!("Opened.\n\nShop (http://{shop}/)\n\n# Shop\ntextbox \"Coupon\" [e1]\nbutton \"Add\" [e2]\nEmpty")
    );
    assert!(crate::session_processes::has_processes("browser-shop"));
    let told = call(&ctx, json!({"action": "click", "target": "e2"})).await;
    assert_eq!(
        told,
        "Clicked e2.\nThe page reported an error: stock is low\nChanged:\n- Empty\n+ 1 item"
    );
    let told = call(
        &ctx,
        json!({"action": "type", "target": "e1", "text": "TEN", "submit": true}),
    )
    .await;
    assert_eq!(
        told,
        "Typed.\nChanged:\n- textbox \"Coupon\" [e1]\n+ textbox \"Coupon\" [e1] = \"TEN\"\n- 1 item\n+ With TEN"
    );
    let told = call(&ctx, json!({"action": "wait", "text": "sold out", "timeout_secs": 1})).await;
    assert_eq!(
        told,
        "\"sold out\" was not there after 1 seconds.\nThe page looks the same."
    );
    let told = call(
        &ctx,
        json!({"action": "evaluate", "script": "innerWidth + innerHeight"}),
    )
    .await;
    assert_eq!(told, "1400\nThe page looks the same.");
    let told = call(&ctx, json!({"action": "messages"})).await;
    assert_eq!(told, "error: stock is low");

    let input = json!({"action": "screenshot"});
    let output = BrowserTool.execute(input, ctx.clone()).await.expect("a picture");
    assert_eq!(output.output, format!("Picture of Shop (http://{shop}/)"));
    assert_eq!(
        (output.images.len(), output.images[0].media_type.as_str()),
        (1, "image/png")
    );

    forget_session("browser-shop");
    let told = call(&ctx, json!({"action": "look"})).await;
    assert!(told.contains("no page is open"), "{told}");
    for _ in 0..100 {
        if !crate::session_processes::has_processes("browser-shop") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the browser outlived its session");
}
