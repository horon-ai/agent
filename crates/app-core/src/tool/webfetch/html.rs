//! Turns an HTML page into text a model can read.
//!
//! The page is read once, tag by tag. Every element whose text is changed as a
//! whole (a link, a list item, a table cell, ...) collects it in its own
//! [`Frame`] and hands it to the element around it when it ends. Pages leave
//! out closing tags, so an end closes whatever is still open inside.

use std::borrow::Cow;
use std::collections::HashSet;

/// Links whose target exceeds this length are rendered as their text only. Long
/// URLs are typically encoded payloads (pre-filled editors, tracking parameters,
/// data URIs) whose cost far exceeds their navigational value.
const MAX_URL_CHARS: usize = 300;
/// Elements deeper than this are read as part of the element around them.
const MAX_DEPTH: usize = 64;
/// With less text than this left, a page is read again with its side parts.
const SPARSE_CHARS: usize = 200;

/// Never text for a reader: code, styles, drawings and form controls.
const SKIPPED: [&str; 15] = [
    "script", "style", "svg", "iframe", "template", "select", "datalist", "textarea", "button", "canvas", "video",
    "audio", "object", "map", "head",
];
/// Navigation and side content by definition of the element. Leaves out
/// `<header>` and `<footer>`, which often hold the title, byline and date, and
/// `<form>`, which some frameworks put around the whole page.
const CHROME: [&str; 4] = ["nav", "aside", "noscript", "dialog"];
/// Elements that have no content and no end tag.
const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Style {
    Markdown,
    Text,
}

/// The text of `html`. A page with next to no text outside its navigation, side
/// notes and `<noscript>` is given with them.
pub(super) fn render(html: &str, style: Style) -> String {
    let main = Renderer::new(html, style, true).run();
    if main.chars().count() >= SPARSE_CHARS {
        return main;
    }
    let all = Renderer::new(html, style, false).run();
    if all.chars().count() > 2 * main.chars().count() {
        all
    } else {
        main
    }
}

#[derive(Debug, PartialEq)]
enum Kind {
    Root,
    Link(String),
    Strong,
    Emphasis,
    Code,
    Heading(usize),
    Pre(String),
    Quote,
    List { ordered: bool, next: usize },
    Item,
    Table { rows: Vec<Vec<String>> },
    Row { cells: Vec<String> },
    Cell,
}

impl Kind {
    /// The tag that ends the element.
    fn tag(&self) -> &'static str {
        match self {
            Kind::Root => "",
            Kind::Link(_) => "a",
            Kind::Strong => "strong",
            Kind::Emphasis => "em",
            Kind::Code => "code",
            Kind::Heading(_) => "h",
            Kind::Pre(_) => "pre",
            Kind::Quote => "blockquote",
            Kind::List { .. } => "ul",
            Kind::Item => "li",
            Kind::Table { .. } => "table",
            Kind::Row { .. } => "tr",
            Kind::Cell => "td",
        }
    }

    /// Whether an end tag for `tag` looks no further out than this element.
    fn stops(&self, tag: &str) -> bool {
        match self {
            Kind::Root => true,
            Kind::Table { .. } => tag != "table",
            Kind::Cell => !matches!(tag, "td" | "tr" | "table"),
            Kind::List { .. } => tag == "li" || inline(tag),
            Kind::Pre(_) => tag != "pre",
            Kind::Item | Kind::Quote | Kind::Heading(_) => inline(tag),
            _ => false,
        }
    }
}

fn inline(tag: &str) -> bool {
    matches!(tag, "a" | "strong" | "em" | "code")
}

struct Frame {
    kind: Kind,
    out: String,
    /// Whitespace seen since the last character.
    space: bool,
    /// Line breaks owed before the next character.
    breaks: usize,
    /// The same two from before the first character.
    lead: (bool, usize),
}

impl Frame {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            out: String::new(),
            space: false,
            breaks: 0,
            lead: (false, 0),
        }
    }

    fn block(&mut self, breaks: usize) {
        if self.out.is_empty() {
            self.lead.1 = self.lead.1.max(breaks);
        } else {
            self.breaks = self.breaks.max(breaks);
        }
    }

    fn blank(&mut self) {
        if self.out.is_empty() {
            self.lead.0 = true;
        } else {
            self.space = true;
        }
    }

    /// Writes what is owed, then `text` as it is.
    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.breaks > 0 {
            self.out.extend(std::iter::repeat_n('\n', self.breaks.min(2)));
        } else if self.space && !self.out.is_empty() {
            self.out.push(' ');
        }
        (self.breaks, self.space) = (0, false);
        self.out.push_str(text);
    }

    /// Writes `text` with every run of whitespace as one blank.
    fn flow(&mut self, text: &str) {
        for (i, word) in text.split(|c: char| c.is_whitespace()).enumerate() {
            if i > 0 {
                self.blank();
            }
            self.push(word);
        }
    }
}

struct Tag<'a> {
    name: String,
    closing: bool,
    attributes: &'a str,
}

struct Renderer<'a> {
    html: &'a str,
    /// `html` in lower case, byte for byte in the same place.
    lower: String,
    at: usize,
    style: Style,
    skip_chrome: bool,
    title: String,
    /// Elements found to have no end tag further on.
    unended: HashSet<String>,
    frames: Vec<Frame>,
    raised: bool,
}

impl<'a> Renderer<'a> {
    fn new(html: &'a str, style: Style, skip_chrome: bool) -> Self {
        Self {
            html,
            lower: html.to_ascii_lowercase(),
            at: 0,
            style,
            skip_chrome,
            title: String::new(),
            unended: HashSet::new(),
            frames: vec![Frame::new(Kind::Root)],
            raised: false,
        }
    }

    fn run(mut self) -> String {
        while self.at < self.html.len() {
            let rest = &self.html[self.at..];
            let text = rest.find('<').unwrap_or(rest.len());
            if text > 0 {
                self.text(&rest[..text]);
                self.at += text;
                continue;
            }
            match rest.as_bytes().get(1) {
                Some(b'!') if rest.starts_with("<!--") => self.skip_past(4, "-->"),
                Some(b'!' | b'?') => self.skip_past(2, ">"),
                Some(c) if c.is_ascii_alphabetic() || *c == b'/' => match self.tag() {
                    Some(tag) if tag.closing => self.end(&tag.name),
                    Some(tag) => self.start(&tag),
                    None => self.at = self.html.len(),
                },
                _ => {
                    self.text("<");
                    self.at += 1;
                }
            }
        }
        while self.frames.len() > 1 {
            self.close();
        }
        let body = self.frames.pop().map_or_else(String::new, |root| root.out);
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        match (title.is_empty(), body.is_empty()) {
            (true, _) => body,
            (false, true) => title,
            (false, false) => format!("{title}\n\n{body}"),
        }
    }

    fn skip_past(&mut self, from: usize, end: &str) {
        let start = self.at + from;
        self.at = match self.html[start..].find(end) {
            Some(found) => start + found + end.len(),
            None => self.html.len(),
        };
    }

    /// Reads the tag at the current place. `None` when the page ends inside it.
    fn tag(&mut self) -> Option<Tag<'a>> {
        let bytes = self.html.as_bytes();
        let closing = bytes.get(self.at + 1) == Some(&b'/');
        let name_at = self.at + 1 + usize::from(closing);
        let name_end =
            (name_at..bytes.len()).find(|&i| bytes[i].is_ascii_whitespace() || matches!(bytes[i], b'>' | b'/'))?;
        // A `>` inside a quoted value doesn't end the tag.
        let (mut quote, mut after_equals) = (None, false);
        let end = (name_end..bytes.len()).find(|&i| {
            let c = bytes[i];
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if after_equals && matches!(c, b'"' | b'\'') => quote = Some(c),
                None if c == b'>' => return true,
                None => {}
            }
            if !c.is_ascii_whitespace() {
                after_equals = c == b'=' && quote.is_none();
            }
            false
        })?;
        self.at = end + 1;
        Some(Tag {
            name: self.lower[name_at..name_end].to_string(),
            closing,
            attributes: &self.html[name_end..end],
        })
    }

    /// Moves past the end tag of `name`, whose start tag was just read. False
    /// when it has none.
    fn skip_element(&mut self, name: &str) -> bool {
        if self.unended.contains(name) {
            return false;
        }
        let (open, close) = (format!("<{name}"), format!("</{name}"));
        let ends = |at: usize| {
            self.lower
                .as_bytes()
                .get(at)
                .is_none_or(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'))
        };
        let nests = !matches!(name, "script" | "style" | "textarea");
        let (mut depth, mut at) = (1usize, self.at);
        while let Some(found) = self.lower[at..].find('<') {
            at += found;
            let rest = &self.lower[at..];
            if rest.starts_with(&close) && ends(at + close.len()) {
                depth -= 1;
                if depth == 0 {
                    self.at = rest.find('>').map_or(self.lower.len(), |end| at + end + 1);
                    return true;
                }
            } else if nests && rest.starts_with(&open) && ends(at + open.len()) {
                depth += 1;
            }
            at += 1;
        }
        self.unended.insert(name.to_string());
        false
    }

    fn top(&mut self) -> &mut Frame {
        // The root frame is never closed while the page is read.
        let last = self.frames.len() - 1;
        &mut self.frames[last]
    }

    fn within(&self, wanted: impl Fn(&Kind) -> bool) -> bool {
        self.frames.iter().any(|frame| wanted(&frame.kind))
    }

    fn in_pre(&self) -> bool {
        self.within(|kind| matches!(kind, Kind::Pre(_)))
    }

    fn open(&mut self, kind: Kind) {
        if self.frames.len() < MAX_DEPTH {
            self.frames.push(Frame::new(kind));
        }
    }

    fn text(&mut self, raw: &str) {
        let text = decode_entities(raw);
        if self.in_pre() {
            self.top().out.push_str(&text);
            return;
        }
        // Between a list and its items, or a table and its rows, there is only
        // the page's own formatting.
        if text.trim().is_empty()
            && matches!(
                self.top().kind,
                Kind::List { .. } | Kind::Table { .. } | Kind::Row { .. }
            )
        {
            return;
        }
        let raised = std::mem::take(&mut self.raised);
        if raised && text.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '+' | '−')) {
            self.top().push("^");
        }
        self.top().flow(&text);
    }

    fn start(&mut self, tag: &Tag<'_>) {
        let name = tag.name.as_str();
        if name == "title" && self.title.is_empty() && !self.within(|kind| *kind != Kind::Root) {
            let from = self.at;
            if self.skip_element(name) {
                let end = self.lower[..self.at].rfind("</").unwrap_or(from);
                self.title = decode_entities(&self.html[from..end.max(from)]).into_owned();
            }
            return;
        }
        // The title is the one thing in the head that a reader sees.
        if name == "head" {
            return;
        }
        let in_heading = self.within(|kind| matches!(kind, Kind::Heading(_)));
        let skipped = SKIPPED.contains(&name) && !(name == "button" && in_heading);
        if skipped || (self.skip_chrome && CHROME.contains(&name)) {
            let gap = !matches!(name, "script" | "style" | "template");
            if self.skip_element(name) && gap && !self.in_pre() {
                self.top().blank();
            } else if matches!(name, "script" | "style") && self.unended.contains(name) {
                self.at = self.html.len();
            }
            return;
        }
        if self.in_pre() {
            self.start_in_pre(tag);
            return;
        }
        match name {
            "br" => {
                let owed = self.top().breaks;
                self.top().block(owed + 1);
            }
            "hr" => {
                self.top().block(2);
                self.top().push("---");
                self.top().block(2);
            }
            "img" => self.image(tag),
            "wbr" | "input" => {}
            "a" => {
                self.end("a");
                if !self.within(|kind| *kind == Kind::Code) {
                    self.open(Kind::Link(attribute(tag.attributes, "href").into_owned()));
                }
            }
            "strong" | "b" if !self.within(|kind| *kind == Kind::Strong) => self.open(Kind::Strong),
            "em" | "i" if !self.within(|kind| *kind == Kind::Emphasis) => self.open(Kind::Emphasis),
            "code" | "kbd" | "samp" | "tt" if !self.within(|kind| *kind == Kind::Code) => self.open(Kind::Code),
            "sup" => self.raised = self.top().out.ends_with(char::is_alphanumeric) && !self.top().space,
            "pre" => {
                self.top().block(2);
                self.open(Kind::Pre(language(tag.attributes)));
                // The first line break belongs to the tag.
                let rest = &self.html[self.at..];
                self.at += if rest.starts_with("\r\n") {
                    2
                } else {
                    usize::from(rest.starts_with('\n'))
                };
            }
            "blockquote" => self.open(Kind::Quote),
            "ul" | "ol" | "menu" => {
                let next = attribute(tag.attributes, "start").trim().parse();
                self.open(Kind::List {
                    ordered: name == "ol",
                    next: next.unwrap_or(1),
                });
            }
            "li" => {
                self.end("li");
                self.open(Kind::Item);
            }
            "table" => self.open(Kind::Table { rows: Vec::new() }),
            "tr" => {
                self.end("tr");
                self.open(Kind::Row { cells: Vec::new() });
            }
            "td" | "th" => {
                self.end("td");
                self.open(Kind::Cell);
            }
            _ => match heading(name) {
                Some(level) => {
                    self.end("h");
                    if self.within(|kind| matches!(kind, Kind::Link(_))) {
                        self.top().block(2);
                    } else {
                        self.open(Kind::Heading(level));
                    }
                }
                None => self.top().block(breaks_around(name)),
            },
        }
    }

    /// In preformatted text, only what starts a line counts.
    fn start_in_pre(&mut self, tag: &Tag<'_>) {
        let class = language(tag.attributes);
        let last = self.frames.len() - 1;
        let frame = &mut self.frames[last];
        if let Kind::Pre(known) = &mut frame.kind
            && known.is_empty()
        {
            *known = class;
        }
        let new_line =
            tag.name == "br" || (breaks_around(&tag.name) > 0 && !frame.out.is_empty() && !frame.out.ends_with('\n'));
        if new_line {
            frame.out.push('\n');
        }
    }

    fn image(&mut self, tag: &Tag<'_>) {
        let alt = attribute(tag.attributes, "alt");
        let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
        if alt.is_empty() {
            return;
        }
        let source = attribute(tag.attributes, "src");
        let linked = self.within(|kind| matches!(kind, Kind::Link(_)));
        if linked || self.style == Style::Text {
            self.top().push(&alt);
        } else if source.is_empty() || source.len() > MAX_URL_CHARS || source.starts_with("data:") {
            self.top().push(&format!("![{alt}]"));
        } else {
            self.top().push(&format!("![{alt}]({source})"));
        }
    }

    fn end(&mut self, name: &str) {
        let name = match name {
            "b" => "strong",
            "i" => "em",
            "kbd" | "samp" | "tt" => "code",
            "ol" | "menu" => "ul",
            "th" => "td",
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "h",
            other => other,
        };
        for index in (1..self.frames.len()).rev() {
            if self.frames[index].kind.tag() == name {
                while self.frames.len() > index {
                    self.close();
                }
                return;
            }
            if self.frames[index].kind.stops(name) {
                break;
            }
        }
        if self.in_pre() {
            let out = &mut self.top().out;
            if breaks_around(name) > 0 && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
        } else if !VOID.contains(&name) {
            self.top().block(breaks_around(name));
        }
    }

    /// Ends the innermost element and writes it into the one around it.
    fn close(&mut self) {
        let Some(Frame {
            kind,
            out,
            space,
            breaks,
            lead,
        }) = self.frames.pop()
        else {
            return;
        };
        let markdown = self.style == Style::Markdown;
        let plain = self.within(|kind| *kind == Kind::Code);
        let hand_over = |text: String, parent: &mut Frame| {
            if lead.0 {
                parent.blank();
            }
            parent.block(lead.1);
            parent.push(&text);
            if space {
                parent.blank();
            }
            parent.block(breaks);
        };
        match kind {
            Kind::Root => {}
            Kind::Link(href) => {
                let text = if markdown { link(&href, &out) } else { out };
                hand_over(text, self.top());
            }
            Kind::Strong | Kind::Emphasis => {
                let mark = if kind == Kind::Strong { "**" } else { "*" };
                let marked = markdown && !plain && !out.contains('\n') && out.contains(char::is_alphanumeric);
                let text = if marked { format!("{mark}{out}{mark}") } else { out };
                hand_over(text, self.top());
            }
            Kind::Code => {
                let text = if markdown && !out.is_empty() && !out.contains('\n') {
                    code(&out)
                } else {
                    out
                };
                hand_over(text, self.top());
            }
            Kind::Heading(level) => {
                let text = one_line(&out);
                if text.contains(char::is_alphanumeric) {
                    let text = if markdown {
                        format!("{} {text}", "#".repeat(level))
                    } else {
                        text
                    };
                    self.block(&text, 2);
                }
            }
            Kind::Pre(language) => {
                let text = out.trim_end();
                if !text.is_empty() && !is_line_numbers(text) {
                    let text = if markdown {
                        fenced(text, &language)
                    } else {
                        text.to_string()
                    };
                    self.block(&text, 2);
                }
            }
            Kind::Quote => {
                let text = if markdown { indented(&out, "> ", "> ") } else { out };
                self.block(&text, 2);
            }
            Kind::List { .. } => match self.top().kind {
                Kind::Item => self.block(&out, 1),
                // Put beside its item instead of inside it.
                Kind::List { .. } => self.block(&indented(&out, "  ", "  "), 1),
                _ => self.block(&out, 2),
            },
            Kind::Item => {
                let marker = match &mut self.top().kind {
                    Kind::List { ordered: true, next } => {
                        *next += 1;
                        format!("{}. ", *next - 1)
                    }
                    _ => "- ".to_string(),
                };
                if !out.is_empty() {
                    let text = indented(&out, &marker, &" ".repeat(marker.len()));
                    self.block(&text, 1);
                }
            }
            Kind::Cell => match &mut self.top().kind {
                Kind::Row { cells } => cells.push(out),
                _ => self.block(&out, 2),
            },
            Kind::Row { mut cells } => {
                if !out.is_empty() {
                    cells.push(out);
                }
                match &mut self.top().kind {
                    Kind::Table { rows } => rows.push(cells),
                    _ => self.block(&cells.join(" | "), 1),
                }
            }
            Kind::Table { rows } => {
                self.block(&out, 2);
                self.block(&table(rows, markdown), 2);
            }
        }
    }

    fn block(&mut self, text: &str, breaks: usize) {
        if !text.is_empty() {
            let top = self.top();
            top.block(breaks);
            top.push(text);
            top.block(breaks);
        }
    }
}

fn heading(name: &str) -> Option<usize> {
    let level = name.strip_prefix('h')?.parse().ok()?;
    (1..=6).contains(&level).then_some(level)
}

/// How many line breaks set the element apart from its neighbors.
fn breaks_around(name: &str) -> usize {
    match name {
        "p" | "article" | "section" | "main" | "header" | "footer" | "figure" | "dl" | "fieldset" | "details"
        | "ul" | "h" | "table" | "blockquote" | "pre" => 2,
        "div" | "dt" | "dd" | "li" | "tr" | "address" | "figcaption" | "summary" | "center" | "caption" | "form"
        | "nav" | "aside" | "option" | "legend" | "title" => 1,
        _ => 0,
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A link as Markdown, without a target that costs more than it tells: a bare
/// icon, an address that is really data, or a place on the same page.
fn link(href: &str, text: &str) -> String {
    let (href, text) = (href.trim(), one_line(text));
    if href.starts_with('#') && !text.contains(char::is_alphanumeric) {
        return String::new();
    }
    let script = href
        .get(..11)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("javascript:"));
    if text.is_empty() || href.is_empty() || href.starts_with('#') || script || href.chars().count() > MAX_URL_CHARS {
        return text;
    }
    format!("[{text}]({href})")
}

fn code(text: &str) -> String {
    if text.contains('`') {
        format!("`` {text} ``")
    } else {
        format!("`{text}`")
    }
}

fn fenced(text: &str, language: &str) -> String {
    let fence = if text.contains("```") { "````" } else { "```" };
    format!("{fence}{language}\n{text}\n{fence}")
}

/// Whether the text only numbers the lines of the code beside it.
fn is_line_numbers(text: &str) -> bool {
    let mut numbers = text.split_whitespace().map(str::parse::<usize>);
    let Some(Ok(first)) = numbers.next() else {
        return false;
    };
    let mut last = first;
    numbers.all(|number| number.is_ok_and(|number| std::mem::replace(&mut last, number) + 1 == number)) && last > first
}

fn indented(text: &str, first: &str, rest: &str) -> String {
    let mut out = String::with_capacity(text.len() + first.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.is_empty() {
            out.push_str(rest.trim_end());
        } else {
            out.push_str(if i == 0 { first } else { rest });
            out.push_str(line);
        }
    }
    out
}

/// The rows as a table, or one after the other when the page uses the table to
/// place whole blocks of text.
fn table(mut rows: Vec<Vec<String>>, markdown: bool) -> String {
    rows.retain(|cells| cells.iter().any(|cell| !cell.is_empty()));
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let layout = columns < 2
        || rows
            .iter()
            .flatten()
            .any(|cell| cell.contains('\n') && (cell.len() > 200 || cell.contains("```")));
    if layout {
        let cells = rows.into_iter().flatten().filter(|cell| !cell.is_empty());
        return cells.collect::<Vec<_>>().join("\n\n");
    }
    let mut out = String::new();
    for (i, cells) in rows.iter().enumerate() {
        let cells = cells.iter().map(|cell| one_line(cell));
        if markdown {
            let mut cells = cells.map(|cell| cell.replace('|', "\\|")).collect::<Vec<_>>();
            cells.resize(columns, String::new());
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
            if i == 0 {
                out.push_str(&format!("|{}\n", " --- |".repeat(columns)));
            }
        } else {
            out.push_str(&cells.collect::<Vec<_>>().join(" | "));
            out.push('\n');
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// The language a code block names in its class.
fn language(attributes: &str) -> String {
    let class = attribute(attributes, "class");
    class
        .split_whitespace()
        .find_map(|class| class.strip_prefix("language-").or_else(|| class.strip_prefix("lang-")))
        .filter(|language| language.len() <= 20 && !matches!(*language, "none" | "plaintext" | "text"))
        .unwrap_or("")
        .to_string()
}

/// The value of an attribute, decoded. Empty without one.
fn attribute<'a>(attributes: &'a str, wanted: &str) -> Cow<'a, str> {
    let mut rest = attributes;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return Cow::Borrowed("");
        }
        // An `=` at the start is part of the name.
        let end = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| c.is_ascii_whitespace() || matches!(c, '=' | '/'))
            .map_or(rest.len(), |(at, _)| at);
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (from, until) = match quote {
                Some(quote) => (1, after[1..].find(quote).map_or(after.len(), |i| i + 1)),
                None => (0, after.find(|c: char| c.is_ascii_whitespace()).unwrap_or(after.len())),
            };
            value = &after[from..until];
            rest = after.get(until + from..).unwrap_or("");
        }
        if name.eq_ignore_ascii_case(wanted) {
            return decode_entities(value);
        }
    }
}

/// U+00A0 to U+00FF by name, in order.
const LATIN: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn sup2 \
     sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc Atilde Auml \
     Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml \
     times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil \
     egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash \
     ugrave uacute ucirc uuml yacute thorn yuml";

const NAMED: [(&str, char); 58] = [
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("AMP", '&'),
    ("LT", '<'),
    ("GT", '>'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("sbquo", '‚'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("bdquo", '„'),
    ("hellip", '…'),
    ("bull", '•'),
    ("prime", '′'),
    ("lsaquo", '‹'),
    ("rsaquo", '›'),
    ("euro", '€'),
    ("trade", '™'),
    ("dagger", '†'),
    ("permil", '‰'),
    ("ensp", ' '),
    ("emsp", ' '),
    ("thinsp", ' '),
    ("zwnj", '\u{200c}'),
    ("zwj", '\u{200d}'),
    ("larr", '←'),
    ("uarr", '↑'),
    ("rarr", '→'),
    ("darr", '↓'),
    ("harr", '↔'),
    ("rArr", '⇒'),
    ("hArr", '⇔'),
    ("minus", '−'),
    ("infin", '∞'),
    ("ne", '≠'),
    ("le", '≤'),
    ("ge", '≥'),
    ("asymp", '≈'),
    ("equiv", '≡'),
    ("sum", '∑'),
    ("radic", '√'),
    ("part", '∂'),
    ("isin", '∈'),
    ("check", '✓'),
    ("alpha", 'α'),
    ("beta", 'β'),
    ("gamma", 'γ'),
    ("delta", 'δ'),
    ("lambda", 'λ'),
    ("mu", 'μ'),
    ("pi", 'π'),
    ("sigma", 'σ'),
    ("omega", 'ω'),
];

/// `text` with its entities as the characters they stand for.
pub(in crate::tool) fn decode_entities(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match entity(rest) {
            Some((decoded, length)) => {
                // A soft hyphen only says where a word may break.
                out.extend(Some(decoded).filter(|c| *c != '\u{ad}'));
                rest = &rest[length..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The character `text` starts with as an entity, and the entity's length.
fn entity(text: &str) -> Option<(char, usize)> {
    let end = text.bytes().take(12).position(|c| c == b';')?;
    let name = &text[1..end];
    let decoded = if let Some(number) = name.strip_prefix('#') {
        let hex = number.strip_prefix(['x', 'X']);
        let code = hex.map_or_else(|| number.parse::<u32>(), |hex| u32::from_str_radix(hex, 16));
        char::from_u32(code.ok()?).filter(|c| *c != '\0')?
    } else if let Some((_, decoded)) = NAMED.iter().find(|(known, _)| *known == name) {
        *decoded
    } else {
        let place = LATIN.split_whitespace().position(|known| known == name)?;
        char::from_u32(0xa0 + place as u32)?
    };
    Some((decoded, end + 1))
}

#[cfg(test)]
#[path = "html_tests.rs"]
mod tests;
