//! A real browser on pages served by this machine.
//!
//! The CI step that sets `HORON_TEST_BROWSER` runs where one is installed.

use super::*;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;

const FORM: &str = r#"<!doctype html><title>Sign up</title>
<h1>Create an account</h1>
<nav><a href="/">Home</a> <a href="/help?x=1">Help</a></nav>
<p>It is <b>free</b> and takes
   a minute.</p>
<form action="/done">
  <label>Name <input name=name></label>
  <label for=mail>Email</label> <input id=mail name=mail type=email value="a@b.c">
  <input name=key type=password value=secret aria-label=Key>
  <select name=plan aria-label=Plan><option value=f>Free<option value=p>Paid</select>
  <label><input type=checkbox name=ok> I agree</label>
  <button>Sign up</button> <button type=button disabled>Later</button>
</form>
<ul><li>One<li>Two</ul>
<table><tr><th>Day<th>Price<tr><td>Mon<td>3</table>
<p hidden>not shown</p><script>"not shown"</script>
<div onclick="document.title='pressed'">Press me</div>"#;

const DONE: &str = "<!doctype html><title>Done</title><p id=got></p><a href=/form>Again</a>
<script>got.textContent = decodeURIComponent(location.search)</script>";

const OBSTACLES: &str = r#"<!doctype html><title>Obstacles</title>
<button id=off disabled>Off</button><button id=under>Under</button>
<div class=veil style="position:fixed;inset:0">Please wait</div>"#;

const NESTED: &str = r#"<!doctype html><title>Nested</title>
<div style="height:3000px">Far above</div>
<iframe title=Inner srcdoc="<button onclick='parent.document.title=&quot;framed&quot;'>In a frame</button>"></iframe>
<div id=host></div>
<label><input type=checkbox style="display:none" onchange="document.title='dark ' + this.checked"> Dark mode</label>
<script>
  const root = host.attachShadow({mode: 'open'});
  root.innerHTML = '<button>In a shadow</button>';
  root.firstChild.onclick = () => { document.title = 'shadowed'; };
</script>"#;

const EVENTS: &str = r#"<!doctype html><title>Events</title>
<button id=ask onclick="document.title = String(confirm('Delete it?'))">Ask</button>
<button id=open onclick="window.open('/form')">Open</button>
<button id=late onclick="fetch('/slow').then(() => { document.body.append('It arrived') })">Late</button>
<button id=fail onclick="console.warn('careful', 3); fetch('/missing'); setTimeout(() => { throw new TypeError('broken') })">Fail</button>"#;

const FIELDS: &str = r#"<!doctype html><title>Fields</title>
<form action="/done"><input id=mail name=mail type=email value="a@b.c"><input type=date id=day name=day></form>
<textarea id=long>one</textarea><div id=rich contenteditable>rich</div>
<div style="height:5000px"></div><p>The end</p>"#;

const CODE: &str = "<!doctype html><title>Code</title>
<pre>fn main() {\n    <b>let</b> x = 1;\n\n}</pre><p id=long></p><a href=/file>Get it</a>
<button onclick='for(;;){}'>Freeze</button>
<script>long.textContent = 'word '.repeat(300) + 'end'</script>";

/// Serves the pages above until the test ends.
async fn site() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = format!("http://{}", listener.local_addr().expect("an address"));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                while matches!(stream.read_line(&mut request).await, Ok(1..)) && !request.ends_with("\r\n\r\n") {}
                let path = request.split(' ').nth(1).unwrap_or("/");
                let path = path.split('?').next().unwrap_or(path);
                if path == "/slow" {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                let (status, page) = match path {
                    "/form" => ("200 OK", FORM),
                    "/done" => ("200 OK", DONE),
                    "/obstacles" => ("200 OK", OBSTACLES),
                    "/nested" => ("200 OK", NESTED),
                    "/events" => ("200 OK", EVENTS),
                    "/fields" => ("200 OK", FIELDS),
                    "/code" => ("200 OK", CODE),
                    "/file" => ("200 OK\r\nContent-Disposition: attachment; filename=\"a.csv\"", "1,2"),
                    "/slow" => ("200 OK", ""),
                    _ => ("404 Not Found", "nothing"),
                };
                let head =
                    format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n");
                let answer = format!("{head}Content-Length: {}\r\n\r\n{page}", page.len());
                // A browser may leave before the answer.
                drop(stream.write_all(answer.as_bytes()).await);
            });
        }
    });
    address
}

const WAIT: Duration = Duration::from_secs(20);

/// A browser that shows `path`, or `None` where no browser is to be tested.
async fn at(path: &str) -> Option<(Browser, String)> {
    if std::env::var_os("HORON_TEST_BROWSER").is_none() {
        eprintln!("skipped: HORON_TEST_BROWSER is not set");
        return None;
    }
    let program = crate::find().expect("an installed browser");
    let browser = Browser::start(&program, false).await.expect("the browser starts");
    let site = site().await;
    assert!(
        browser
            .open(&format!("{site}{path}"), WAIT)
            .await
            .expect("the page opens")
    );
    Some((browser, site))
}

async fn seen(browser: &Browser) -> Outline {
    browser.look(None, 10_000).await.expect("the page")
}

async fn click(browser: &Browser, target: &str) {
    browser.click(target).await.expect("a click");
    assert!(browser.settle(WAIT).await.expect("a page at rest"));
}

fn why<T: std::fmt::Debug>(answer: Result<T>) -> String {
    format!("{:#}", answer.expect_err("a refusal"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_is_read_filled_and_sent() {
    let Some((browser, site)) = at("/form").await else {
        return;
    };
    let page = seen(&browser).await;
    assert_eq!((page.title.as_str(), page.url), ("Sign up", format!("{site}/form")));
    assert_eq!(
        page.text,
        "\
# Create an account
link \"Home\" [e1] → /
link \"Help\" [e2] → /help?x=1
It is free and takes a minute.
textbox \"Name\" [e3]
email \"Email\" [e4] = \"a@b.c\"
password \"Key\" [e5] = (hidden)
select \"Plan\" [e6] = \"Free\" of Free | Paid
checkbox \"I agree\" [e7]
button \"Sign up\" [e8]
button \"Later\" [e9] disabled
- One
- Two
Day | Price
Mon | 3
clickable \"Press me\" [e10]"
    );
    let part = browser.look(Some("form"), 60).await.expect("a part");
    assert_eq!(
        (part.text.as_str(), part.dropped),
        ("textbox \"Name\" [e3]\nemail \"Email\" [e4] = \"a@b.c\"", 5)
    );

    click(&browser, "e10").await;
    assert_eq!(seen(&browser).await.title, "pressed");
    browser.type_text("e3", "Ann Ö", false).await.expect("typing");
    browser.type_text("e3", "Bo", false).await.expect("typing over it");
    assert_eq!(browser.select("e6", "paid").await.expect("an option"), "Paid");
    click(&browser, "e7").await;
    assert!(seen(&browser).await.text.contains("checkbox \"I agree\" [e7] checked"));
    click(&browser, "e8").await;

    let page = seen(&browser).await;
    assert_eq!(page.title, "Done");
    // A mark is never given out twice, so an old one cannot name a new element.
    assert_eq!(
        page.text,
        "?name=Bo&mail=a@b.c&key=secret&plan=p&ok=on\nlink \"Again\" [e11] → /form"
    );
    assert!(why(browser.click("e3").await).contains("e3 is no longer on the page"));
    assert!(browser.back(WAIT).await.expect("the page before"));
    assert_eq!(seen(&browser).await.title, "Sign up");
    browser.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_pressed_says_why() {
    let Some((browser, _)) = at("/obstacles").await else {
        return;
    };
    assert_eq!(why(browser.click("#off").await), "#off is disabled");
    assert_eq!(
        why(browser.click("#under").await),
        "#under is covered by <div.veil> \"Please wait\""
    );
    assert_eq!(
        why(browser.click("#none").await),
        "nothing on the page matches \"#none\""
    );
    assert!(why(browser.click("][").await).contains("neither a mark such as e12 nor a CSS selector"));
    assert!(why(browser.type_text("#under", "x", false).await).contains("takes no text"));
    assert!(why(browser.press("Entr").await).contains("is not a key"));
    let nowhere = why(browser.open("http://127.0.0.1:1/", WAIT).await);
    assert!(nowhere.contains("did not open: net::ERR_"), "{nowhere}");
    browser.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_shadows_and_styled_switches_are_reached() {
    let Some((browser, _)) = at("/nested").await else {
        return;
    };
    let page = seen(&browser).await;
    assert_eq!(
        page.text,
        "\
Far above
frame \"Inner\"
button \"In a frame\" [e1]
button \"In a shadow\" [e2]
checkbox \"Dark mode\" [e3]"
    );
    for (mark, title) in [("e1", "framed"), ("e2", "shadowed"), ("e3", "dark true")] {
        click(&browser, mark).await;
        assert_eq!(seen(&browser).await.title, title);
    }
    assert!(
        seen(&browser)
            .await
            .text
            .ends_with("checkbox \"Dark mode\" [e3] checked")
    );
    browser.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dialogs_windows_requests_and_errors_are_noticed() {
    let Some((browser, site)) = at("/events").await else {
        return;
    };
    click(&browser, "#ask").await;
    assert_eq!(seen(&browser).await.title, "false");
    assert_eq!(
        browser.take_news(),
        ["The page showed a dialog (confirm): \"Delete it?\". It was dismissed."]
    );
    browser.accept_dialogs(true);
    click(&browser, "#ask").await;
    assert_eq!(seen(&browser).await.title, "true");

    // The answer comes after the page was still for a while.
    click(&browser, "#late").await;
    assert!(seen(&browser).await.text.contains("It arrived"));

    browser.take_messages();
    click(&browser, "#fail").await;
    let mut said = Vec::new();
    for _ in 0..50 {
        said.extend(
            browser
                .take_messages()
                .into_iter()
                .map(|message| (message.level, message.text)),
        );
        if said.len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let told = |level: &str, text: &str| {
        said.iter()
            .any(|(said, message)| said == level && message.contains(text))
    };
    assert!(told("warning", "careful 3"), "{said:?}");
    assert!(told("error", "TypeError: broken"), "{said:?}");
    assert!(told("error", &format!("404 (Not Found) ({site}/missing)")), "{said:?}");

    browser.take_news();
    click(&browser, "#open").await;
    assert_eq!(seen(&browser).await.title, "Sign up");
    assert_eq!(
        browser.take_news(),
        ["It opened a new page, which is the one in use now."]
    );
    let closed = browser.evaluate("window.close()", WAIT).await.expect("a script");
    assert!(
        ["undefined", "the page moved on"].contains(&closed.as_str()),
        "{closed}"
    );
    for _ in 0..50 {
        if !browser.take_news().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(seen(&browser).await.title, "true");
    browser.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn text_keys_scripts_and_pictures() {
    let Some((browser, _)) = at("/fields").await else {
        return;
    };
    let value = async |script: &str| browser.evaluate(script, WAIT).await.expect("a value");
    browser.type_text("#mail", "d", true).await.expect("more text");
    browser.type_text("#long", " two", true).await.expect("more text");
    browser.type_text("#rich", "plain", false).await.expect("new text");
    browser.type_text("#day", "2026-12-24", false).await.expect("a date");
    assert_eq!(
        value("[mail.value, long.value, rich.textContent, day.value].join()").await,
        "a@b.cd,one two,plain,2026-12-24"
    );
    browser.type_text("#long", "", false).await.expect("no text");
    assert_eq!(value("long.value").await, "");
    assert!(why(browser.type_text("#day", "tomorrow", false).await).contains("it takes values such as 2026-12-24"));

    assert_eq!(
        value("const list = await Promise.resolve([1]); ({list})").await,
        "{\n  \"list\": [\n    1\n  ]\n}"
    );
    assert_eq!(value("null").await, "null");
    assert_eq!(
        why(browser.evaluate("missing.name", WAIT).await),
        "ReferenceError: missing is not defined"
    );

    let far = browser.scroll(None, Scroll::Bottom).await.expect("the end");
    assert!(far.ends_with(" pixels seen"), "{far}");
    assert_ne!(value("Math.round(scrollY)").await, "0");
    assert!(
        browser
            .wait_for(None, Some("the END"), false, WAIT)
            .await
            .expect("the text")
    );
    assert!(
        !browser
            .wait_for(Some("#none"), None, false, Duration::from_millis(200))
            .await
            .expect("nothing")
    );
    assert!(
        browser
            .wait_for(Some("#none"), None, true, WAIT)
            .await
            .expect("nothing")
    );

    browser.resize(390, 844).await.expect("a small window");
    assert_eq!(value("`${innerWidth}x${innerHeight}`").await, "390x844");
    let window = browser.picture(None, false).await.expect("a picture");
    // The size of a PNG is in its first bytes; `iVBORw0KGgo` is how they start.
    assert!(window.starts_with("iVBORw0KGgo"), "{}", &window[..20]);
    let whole = browser.picture(None, true).await.expect("a long picture");
    assert_ne!(window[..40], whole[..40], "the whole page is higher than the window");
    browser.picture(Some("#long"), false).await.expect("one element");

    browser.type_text("#mail", "x@y.z", false).await.expect("an address");
    browser.press("Enter").await.expect("a key");
    assert!(browser.settle(WAIT).await.expect("the next page"));
    assert_eq!(seen(&browser).await.title, "Done");
    browser.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_are_kept_files_are_named_and_a_stuck_page_is_left() {
    let Some((browser, site)) = at("/code").await else {
        return;
    };
    let page = seen(&browser).await.text;
    assert!(page.starts_with("fn main() {\n    let x = 1;\n}\nword word"), "{page}");
    assert!(page.contains('…') && !page.contains("end"), "{page}");
    let part = browser.look(Some("#long"), 10_000).await.expect("one part").text;
    assert!(part.ends_with("word end"), "{part}");

    let file = why(browser.open(&format!("{site}/file"), WAIT).await);
    assert!(file.contains("a file to download (\"a.csv\")"), "{file}");

    // The click is answered at the earliest when the script ends, which is never.
    let pressed = tokio::time::timeout(Duration::from_secs(2), browser.click("button")).await;
    if pressed.is_ok() {
        drop(tokio::time::timeout(Duration::from_secs(1), browser.settle(WAIT)).await);
    }
    assert!(browser.open(&format!("{site}/form"), WAIT).await.expect("a page"));
    assert_eq!(browser.take_news(), ["The page before was stuck and was closed."]);
    assert_eq!(seen(&browser).await.title, "Sign up");
    browser.close().await;
}

fn profiles() -> usize {
    let own = format!("horon-browser-{}-", std::process::id());
    let entries = std::fs::read_dir(std::env::temp_dir()).expect("the folder for temporary files");
    let names = entries.flatten().map(|entry| entry.file_name());
    names.filter(|name| name.to_string_lossy().starts_with(&own)).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_browser_leaves_nothing_behind() {
    let Some((browser, _)) = at("/form").await else { return };
    let pid = browser.pid();
    assert!(horon_agent_platform::is_process_running(pid));
    assert_eq!(profiles(), 1);
    browser.close().await;
    assert!(!horon_agent_platform::is_process_running(pid));
    assert_eq!(profiles(), 0);
    assert!(why(browser.look(None, 100).await).contains("the browser is gone"));
}

/// The agent can end without a chance to clean up. This lets go of what the
/// system would take from it then.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_does_not_outlive_its_owner() {
    let Some((browser, _)) = at("/form").await else { return };
    let mut process = locked(&browser.process).take().expect("its process");
    locked(&browser.link.writer).take();
    process._bound.take();
    assert!(
        process.ended(Duration::from_secs(10)).await,
        "browser {} is still there",
        process.pid
    );
    // Its pipe closes with it, which another task notices.
    for _ in 0..100 {
        if browser.gone().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("a browser that ended is still taken for a running one");
}

#[tokio::test]
async fn a_program_that_is_no_browser_is_reported_with_its_words() {
    let program = std::env::current_exe().expect("this test");
    let started = Browser::start(&program, false);
    let said = why(started.await.map(|_| ()));
    assert!(said.contains("ended") || said.contains("did not start"), "{said}");
}

#[test]
fn a_value_that_lost_its_content_is_told_from_one_that_says_something() {
    for lost in [json!({}), json!([{}, {}]), json!({"0": {}, "1": {}})] {
        assert!(super::without_content(&lost), "{lost}");
    }
    for said in [
        json!([]),
        json!({"a": 1}),
        json!([{}, 2]),
        json!({"a": null}),
        json!(""),
    ] {
        assert!(!super::without_content(&said), "{said}");
    }
}
