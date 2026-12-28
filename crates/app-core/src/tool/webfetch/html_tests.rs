use super::*;

fn markdown(html: &str) -> String {
    render(html, Style::Markdown)
}

#[test]
fn a_page_keeps_its_structure() {
    let html = r##"<!DOCTYPE html><html><head><title>Guide &mdash; Docs</title><style>x{}</style></head><body>
<nav><a href="/">Home</a></nav><form action="/"><h1>Install <a href="#install">¶</a></h1>
<p>Don&#8217;t use <code class="x">npm&nbsp;i</code>, see <a href="/pnpm" title="a > b"><code>pnpm</code> docs</a>&hellip;</p>
<pre><code class="language-rust"><span>fn</span> main() {
    a &lt; 2;


}
</code></pre>
<table><tr><th>Name</th><th>Default</th></tr><tr><td><code>port</code><td>8080 | 9090</table>
<ol start=3><li>One<ul><li>Inner</li></ul></li><li><p>Two</p><pre>x
y</pre></li></ol>
<p>10<sup>6</sup> rows<br>next line<div>a</div><div>b &#x27;c&#x27;</div>
<blockquote><p>quoted</p></blockquote><img src="/d.png" alt="A diagram">
<p>if a < b and c > d</p><script>if (a</b>)</script></form></body></html>"##;
    assert_eq!(
        markdown(html),
        r#"Guide — Docs

# Install

Don’t use `npm i`, see [`pnpm` docs](/pnpm)…

```rust
fn main() {
    a < 2;


}
```

| Name | Default |
| --- | --- |
| `port` | 8080 \| 9090 |

3. One
   - Inner
4. Two

   ```
   x
   y
   ```

10^6 rows
next line
a
b 'c'

> quoted

![A diagram](/d.png)

if a < b and c > d"#
    );
    let text = render(html, Style::Text);
    assert!(
        text.contains("Name | Default\nport | 8080 | 9090\n") && text.contains("see pnpm docs…"),
        "{text}"
    );
}

#[test]
fn a_table_that_places_text_is_no_table() {
    let long = "word ".repeat(60);
    let html = format!(
        "<table><tr><td><pre>1\n2\n3</pre><td><pre>a\nb\nc</pre></table><table><tr><td>x<td><p>{long}<p>end</table>"
    );
    assert_eq!(
        markdown(&html),
        format!("```\na\nb\nc\n```\n\nx\n\n{}\n\nend", long.trim())
    );
}

#[test]
fn a_page_of_side_parts_is_not_empty() {
    assert_eq!(
        markdown("<body><noscript>Turn on scripts.</noscript><div id=root></div>"),
        "Turn on scripts."
    );
    // Side parts without an end don't take the rest of the page with them.
    let html = format!("<nav>menu<p>{}</p>", "text ".repeat(100));
    assert!(markdown(&html).ends_with("text text"));
}

#[test]
fn broken_pages_are_read_to_the_end_in_time() {
    for part in [
        "<blockquote>",
        "<p>a",
        "<svg>",
        "<",
        "<table><tr><td>x",
        "<b>x</i>",
        "<a href=x>x",
        "<!--",
        "</",
        "<a é=\"",
        "&#x110000;",
    ] {
        let started = std::time::Instant::now();
        markdown(&part.repeat(20_000));
        assert!(started.elapsed().as_secs() < 5, "{part}");
    }
}
