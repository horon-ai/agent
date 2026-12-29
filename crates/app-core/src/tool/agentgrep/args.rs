use super::*;
use crate::restricted_paths::Withheld;

pub(super) const MAX_GREP_CONTEXT_LINES: usize = 20;

/// `input` with the options of the `Grep` tool other agents have (`-n`, `-i`,
/// `-C`, `output_mode`) under the names they have here.
///
/// That tool always reads its pattern as a regex, so one of these options makes
/// the search a regex unless the call says otherwise. What has no counterpart
/// (`multiline: true`) stays, to be refused by name.
pub(super) fn settle_grep_options(mut input: Value) -> Value {
    const OPTIONS: [&str; 7] = ["-n", "-i", "-A", "-B", "-C", "output_mode", "head_limit"];
    let Some(sent) = input.as_object_mut() else {
        return input;
    };
    if !sent
        .get("mode")
        .and_then(Value::as_str)
        .is_none_or(|mode| mode == "grep")
    {
        return input;
    }
    for (option, without) in [("offset", json!(0)), ("multiline", json!(false))] {
        if sent.get(option) == Some(&without) {
            sent.remove(option);
        }
    }
    if !OPTIONS.iter().any(|option| sent.contains_key(*option)) {
        return input;
    }
    if sent.get("-n").is_some_and(Value::is_boolean) {
        sent.remove("-n");
    }
    let regex_setting = match sent.get("regex") {
        None => {
            sent.insert("regex".to_string(), json!(true));
            Some(true)
        }
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => None,
    };
    if let Some(ignore_case) = sent.get("-i").and_then(Value::as_bool) {
        sent.remove("-i");
        if ignore_case && let Some(regex) = regex_setting {
            let mut applied = false;
            for name in ["query", "pattern"] {
                if let Some(Value::String(query)) = sent.get_mut(name) {
                    let trimmed = query.trim_end_matches(['\n', '\r']);
                    if !trimmed.is_empty() {
                        *query = if regex {
                            format!("(?i){trimmed}")
                        } else {
                            format!("(?i){}", regex::escape(trimmed))
                        };
                        applied = true;
                    }
                }
            }
            if applied {
                sent.insert("regex".to_string(), json!(true));
            }
        }
    }
    for (option, name) in [("-B", "before"), ("-A", "after")] {
        if let Some(lines) = sent.remove(option) {
            sent.entry(name.to_string()).or_insert(lines);
        }
    }
    if let Some(around) = sent.remove("-C") {
        sent.entry("before").or_insert_with(|| around.clone());
        sent.entry("after").or_insert(around);
    }
    match sent.get("output_mode").and_then(Value::as_str) {
        Some("files_with_matches") => {
            sent.remove("output_mode");
            sent.entry("paths_only").or_insert(json!(true));
        }
        // Every answer opens with the count.
        Some("content" | "count") => {
            sent.remove("output_mode");
        }
        _ => {}
    }
    // There, 0 asks for everything.
    if let Some(limit) = sent.remove("head_limit")
        && limit != json!(0)
    {
        sent.entry("max_regions").or_insert(limit);
    }
    input
}

struct ResolvedSearchScope {
    root: Option<String>,
    /// The file to search when the request names one instead of a folder.
    file: Option<PathBuf>,
    glob: Option<String>,
}

fn resolved_search_scope(
    ctx: &ToolContext,
    path: Option<&str>,
    file: Option<&str>,
    glob: Option<&str>,
) -> ResolvedSearchScope {
    // `file` scopes grep/find to one exact file when `path` is absent.
    let path = path.or(file);
    let Some(path) = path else {
        return ResolvedSearchScope {
            root: None,
            file: None,
            glob: normalized_agentgrep_glob_owned(glob),
        };
    };

    let resolved = resolve_path_arg(ctx, path);
    if resolved.is_file() {
        let root = resolved
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string();
        return ResolvedSearchScope {
            root: Some(root),
            file: Some(resolved),
            glob: None,
        };
    }

    ResolvedSearchScope {
        root: Some(resolved.display().to_string()),
        file: None,
        glob: normalized_agentgrep_glob_owned(glob),
    }
}

/// [`build_grep_args`] plus the regex fallback ladder.
///
/// The second element is a note for the caller to prepend when the requested
/// regex did not compile and the search ran differently.
pub(super) fn build_grep_args_with_note(
    params: &AgentGrepInput,
    ctx: &ToolContext,
) -> Result<(GrepArgs, Option<String>)> {
    let mut args = build_grep_args(params, ctx)?;
    if !args.regex {
        return Ok((args, None));
    }
    let (query, regex, note) = regex_fallback(&args.query);
    args.query = query;
    args.regex = regex;
    Ok((args, note))
}

/// Makes a requested regex compile, or degrades it to a literal search.
///
/// The engine is Rust `regex`, so look-around and backreferences never compile.
/// Escaping the usual accident (a stray brace, an unbalanced parenthesis) keeps
/// most queries searching something close to what was meant; anything else
/// falls back to a literal search rather than failing the call.
pub(super) fn regex_fallback(query: &str) -> (String, bool, Option<String>) {
    let Err(original) = regex::Regex::new(query) else {
        return (query.to_string(), true, None);
    };
    let reason = one_line(&original.to_string());

    let braced = escape_loose_braces(query);
    if braced != query {
        match regex::Regex::new(&braced) {
            Ok(_) => return (braced, true, Some(note(query, &reason, "with escaped braces"))),
            Err(next) if needs_paren_escape(&next.to_string()) => {
                let repaired = escape_unbalanced_parens(&braced);
                if repaired != braced && regex::Regex::new(&repaired).is_ok() {
                    return (repaired, true, Some(note(query, &reason, "with escaped parentheses")));
                }
            }
            Err(_) => {}
        }
    }

    if needs_paren_escape(&original.to_string()) {
        let repaired = escape_unbalanced_parens(query);
        if repaired != query && regex::Regex::new(&repaired).is_ok() {
            return (repaired, true, Some(note(query, &reason, "with escaped parentheses")));
        }
    }

    let literal = query
        .strip_prefix("(?i)")
        .filter(|rest| !rest.is_empty())
        .unwrap_or(query);
    (literal.to_string(), false, Some(note(query, &reason, "literally")))
}

/// Whether text that is nowhere to be found was probably meant as a regex.
///
/// Only for what code seldom spells out: `foo.rs` or `call(x)` stay text.
pub(super) fn reads_as_regex(query: &str) -> bool {
    let marks = [
        "|", ".*", ".+", "\\b", "\\s", "\\w", "\\d", "\\.", "\\(", "\\[", "\\{", "[^", "[a-", "[A-", "[0-", "(?",
    ];
    (query.starts_with('^') || query.ends_with('$') || marks.iter().any(|mark| query.contains(mark)))
        && regex::Regex::new(query).is_ok_and(|pattern| !pattern.is_match("") && !pattern.is_match("\x00"))
}

/// What a search that found nothing went through, since "0 matches" alone reads
/// as the text being nowhere.
pub(super) fn searched_note(args: &GrepArgs, searched: usize, skipped_binary: usize, withheld: &Withheld) -> String {
    let mut note = format!("searched: {searched} files");
    if args.file.is_some() {
        if skipped_binary > 0 {
            note.push_str("; it is binary");
        } else if searched == 0
            && let Some(file_type) = args.file_type.as_deref()
        {
            note.push_str(&format!("; it does not fit type `{file_type}`"));
        }
    } else {
        let filters: Vec<String> = [("glob", &args.glob), ("type", &args.file_type)]
            .into_iter()
            .filter_map(|(name, value)| value.as_ref().map(|value| format!("{name} `{value}`")))
            .collect();
        if searched == 0 && skipped_binary > 0 {
            note.push_str(&format!("; skipped {skipped_binary} binary files"));
        } else if searched == 0 && !filters.is_empty() && !withheld.any() {
            note.push_str(&format!("; none fits {}", filters.join(" and ")));
        }
        let left_out: Vec<&str> = [
            (args.hidden, "hidden (`hidden`)"),
            (args.no_ignore, "ignored (`no_ignore`)"),
        ]
        .into_iter()
        .filter_map(|(included, files)| (!included).then_some(files))
        .collect();
        if !left_out.is_empty() {
            note.push_str(&format!("; left out: {} files", left_out.join(" and ")));
        }
    }
    if args.query.contains('\n') {
        note.push_str("; a match lies within one line, and the text searched for spans several");
    }
    note.push_str(withheld.note());
    note
}

/// The files `args` covers, for [`searched_note`].
pub(super) fn scope_of(args: FindArgs) -> GrepArgs {
    GrepArgs {
        query: String::new(),
        regex: false,
        file_type: args.file_type,
        paths_only: args.paths_only,
        hidden: args.hidden,
        no_ignore: args.no_ignore,
        path: args.path,
        file: args.file,
        glob: args.glob,
    }
}

pub(super) fn literal_note(query: &str) -> String {
    format!("[The text '{query}' is nowhere; searched it as a regex, which takes `regex: true`]")
}

fn note(query: &str, error: &str, how: &str) -> String {
    format!("[Regex '{query}' did not compile ({error}); searched {how}]")
}

fn one_line(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::util::truncate_str(&collapsed, 300).to_string()
}

fn needs_paren_escape(error: &str) -> bool {
    error.contains("unclosed group") || error.contains("unopened group")
}

/// Escapes `{` and `}` that cannot be a counted repetition.
///
/// A valid `{N}`, `{N,}`, or `{N,M}` is left alone, as is the brace of a
/// `\p{...}`, `\x{...}`, or `\u{...}` class.
fn escape_loose_braces(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' {
            out.push(ch);
            if index + 1 < chars.len() {
                out.push(chars[index + 1]);
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if ch == '{' {
            if is_class_brace(&chars, index) {
                out.push(ch);
                index += 1;
                continue;
            }
            if let Some(end) = repetition_end(&chars[index + 1..]) {
                for ch in &chars[index..=index + 1 + end] {
                    out.push(*ch);
                }
                index += end + 2;
                continue;
            }
            out.push_str("\\{");
            index += 1;
            continue;
        }
        if ch == '}' {
            out.push_str("\\}");
            index += 1;
            continue;
        }
        out.push(ch);
        index += 1;
    }
    out
}

/// Whether the `{` at `index` opens a `\p{`, `\x{`, or `\u{` class.
fn is_class_brace(chars: &[char], index: usize) -> bool {
    if index < 2 || chars[index - 2] != '\\' || !matches!(chars[index - 1], 'p' | 'x' | 'u') {
        return false;
    }
    // An even number of backslashes before the letter means the backslash itself
    // is escaped, so this brace does not open a class.
    let mut backslashes: usize = 0;
    let mut cursor = index - 2;
    loop {
        backslashes += 1;
        if cursor == 0 || chars[cursor - 1] != '\\' {
            break;
        }
        cursor -= 1;
    }
    !backslashes.is_multiple_of(2)
}

/// Offset of the `}` closing a `{N}`, `{N,}`, or `{N,M}` repetition.
fn repetition_end(rest: &[char]) -> Option<usize> {
    let mut index = 0;
    while index < rest.len() && rest[index].is_ascii_digit() {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    if rest.get(index) == Some(&'}') {
        return Some(index);
    }
    if rest.get(index) == Some(&',') {
        let mut end = index + 1;
        while end < rest.len() && rest[end].is_ascii_digit() {
            end += 1;
        }
        if rest.get(end) == Some(&'}') {
            return Some(end);
        }
    }
    None
}

/// Escapes parentheses that no group can pair with.
fn escape_unbalanced_parens(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut open: Vec<usize> = Vec::new();
    let mut unmatched_close: Vec<usize> = Vec::new();
    let mut in_class = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' {
            index += 2;
            continue;
        }
        if in_class {
            if ch == ']' {
                in_class = false;
            }
            index += 1;
            continue;
        }
        match ch {
            '[' => in_class = true,
            '(' => open.push(index),
            ')' => {
                if open.pop().is_none() {
                    unmatched_close.push(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    if open.is_empty() && unmatched_close.is_empty() {
        return pattern.to_string();
    }
    let mut out = String::with_capacity(pattern.len() + open.len() + unmatched_close.len());
    for (index, ch) in chars.iter().enumerate() {
        if open.contains(&index) || unmatched_close.contains(&index) {
            out.push('\\');
        }
        out.push(*ch);
    }
    out
}

pub(super) fn build_grep_args(params: &AgentGrepInput, ctx: &ToolContext) -> Result<GrepArgs> {
    let query = params
        .query
        .clone()
        .ok_or_else(|| anyhow::anyhow!("agentgrep grep requires 'query'"))?;
    // Copied with the end of its line, which no line holds.
    let query = query.trim_end_matches(['\n', '\r']).to_string();
    if query.is_empty() {
        anyhow::bail!("agentgrep grep requires a non-empty 'query'");
    }
    let scope = resolved_search_scope(
        ctx,
        params.path.as_deref(),
        params.file.as_deref(),
        params.glob.as_deref(),
    );
    Ok(GrepArgs {
        query,
        regex: params.regex.unwrap_or(false),
        file_type: params.file_type.clone(),
        paths_only: params.paths_only.unwrap_or(false),
        hidden: params.hidden.unwrap_or(false),
        no_ignore: params.no_ignore.unwrap_or(false),
        path: scope.root,
        file: scope.file,
        glob: scope.glob,
    })
}

pub(super) fn build_find_args(params: &AgentGrepInput, ctx: &ToolContext) -> Result<FindArgs> {
    let query = params.query.as_deref().unwrap_or_default();
    if query.trim().is_empty()
        && params.path.as_deref().is_none_or(str::is_empty)
        && params.file.as_deref().is_none_or(str::is_empty)
        && normalized_agentgrep_glob(params.glob.as_deref()).is_none()
        && params.file_type.as_deref().is_none_or(str::is_empty)
    {
        return Err(anyhow::anyhow!(
            "agentgrep find requires 'query' unless path, glob, or type narrows the search"
        ));
    }
    let scope = resolved_search_scope(
        ctx,
        params.path.as_deref(),
        params.file.as_deref(),
        params.glob.as_deref(),
    );
    Ok(FindArgs {
        query_parts: query.split_whitespace().map(ToOwned::to_owned).collect(),
        file_type: params.file_type.clone(),
        paths_only: params.paths_only.unwrap_or(false),
        debug_score: params.debug_score.unwrap_or(false),
        max_files: params.max_files.unwrap_or(10).max(1),
        hidden: params.hidden.unwrap_or(false),
        no_ignore: params.no_ignore.unwrap_or(false),
        path: scope.root,
        file: scope.file,
        glob: scope.glob,
    })
}

pub(super) fn build_outline_args(
    params: &AgentGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> Result<OutlineArgs> {
    // Agents sometimes point `path` at the file itself, either instead of or
    // in addition to `file`. Treat a file-valued `path` as the outline target
    // so the file argument is not joined onto it (for example,
    // ".../todo.rs/.../todo.rs").
    if let Some(path) = params.path.as_deref() {
        let resolved = resolve_path_arg(ctx, path);
        if resolved.is_file() {
            return Ok(OutlineArgs {
                file: resolved.display().to_string(),
                max_items: None,
                path: None,
                context_json: context_json_path.map(|path| path.display().to_string()),
            });
        }
    }

    let mut file = outline_file_arg(params)?;
    // Results name files from the workspace, so `file` may already hold `path`.
    if let Some(path) = params.path.as_deref()
        && !resolve_path_arg(ctx, path).join(&file).exists()
        && resolve_path_arg(ctx, &file).is_file()
    {
        file = resolve_path_arg(ctx, &file).display().to_string();
    }
    Ok(OutlineArgs {
        file,
        max_items: None,
        path: resolved_root_string(ctx, params.path.as_deref()),
        context_json: context_json_path.map(|path| path.display().to_string()),
    })
}

pub(super) fn build_smart_args_and_query(
    params: &AgentGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> Result<(SmartArgs, SmartQuery)> {
    let terms = trace_or_smart_terms_owned(params)?;
    let query = parse_smart_query(&terms).map_err(|err| {
        anyhow::anyhow!(
            "{}\n\ntrace queries use a small DSL. Example:\n  agentgrep trace subject:auth_status relation:rendered support:ui",
            err
        )
    })?;
    let scope = resolved_search_scope(
        ctx,
        params.path.as_deref(),
        params.file.as_deref(),
        params.glob.as_deref(),
    );

    let args = SmartArgs {
        terms,
        max_files: params.max_files.unwrap_or(5).max(1),
        max_regions: params.max_regions.unwrap_or(6).max(1),
        full_region: parse_full_region_mode(params.full_region.as_deref())?,
        debug_plan: params.debug_plan.unwrap_or(false),
        debug_score: params.debug_score.unwrap_or(false),
        paths_only: params.paths_only.unwrap_or(false),
        path: scope.root,
        file: scope.file,
        file_type: params.file_type.clone(),
        glob: scope.glob,
        hidden: params.hidden.unwrap_or(false),
        no_ignore: params.no_ignore.unwrap_or(false),
        context_json: context_json_path.map(|path| path.display().to_string()),
    };

    Ok((args, query))
}

pub(super) fn trace_or_smart_terms_owned(params: &AgentGrepInput) -> Result<Vec<String>> {
    if let Some(terms) = params.terms.as_ref().filter(|terms| !terms.is_empty()) {
        return Ok(terms.clone());
    }

    if params.mode == "smart"
        && let Some(query) = params.query.as_deref()
    {
        let split_terms: Vec<String> = query
            .split_whitespace()
            .filter(|term| !term.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if !split_terms.is_empty() {
            return Ok(split_terms);
        }
    }

    let field_hint = if params.mode == "smart" {
        "non-empty 'terms' or 'query'"
    } else {
        "non-empty 'terms'"
    };

    Err(anyhow::anyhow!("agentgrep {} requires {}", params.mode, field_hint))
}

fn outline_file_arg(params: &AgentGrepInput) -> Result<String> {
    params
        .file
        .clone()
        .or_else(|| params.query.clone())
        .or_else(|| params.terms.as_ref().and_then(|terms| terms.first().cloned()))
        .ok_or_else(|| anyhow::anyhow!("agentgrep outline requires 'file' (or legacy 'query' / first term)"))
}

fn parse_full_region_mode(value: Option<&str>) -> Result<FullRegionMode> {
    match value.unwrap_or("auto").trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(FullRegionMode::Auto),
        "always" => Ok(FullRegionMode::Always),
        "never" => Ok(FullRegionMode::Never),
        other => Err(anyhow::anyhow!(
            "agentgrep trace full_region must be one of: auto, always, never; got {other}"
        )),
    }
}

fn resolved_root_string(ctx: &ToolContext, path: Option<&str>) -> Option<String> {
    path.map(|path| resolve_path_arg(ctx, path).display().to_string())
}

pub(super) fn resolve_search_root(ctx: &ToolContext, path: Option<&str>) -> Result<PathBuf> {
    path.map(|path| resolve_path_arg(ctx, path))
        .or_else(|| ctx.working_dir.clone())
        .ok_or_else(|| anyhow::anyhow!("agentgrep requires a session working directory"))
}

pub(super) fn summarize_agentgrep_request(
    params: &AgentGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> String {
    let mut parts = vec![format!("mode={}", params.mode)];
    if let Some(query) = params.query.as_deref() {
        parts.push(format!("query={}", util::truncate_str(query, 80)));
    }
    if let Some(file) = params.file.as_deref() {
        parts.push(format!("file={file}"));
    }
    if let Some(terms) = params.terms.as_ref() {
        parts.push(format!("terms={}", util::truncate_str(&terms.join(" "), 80)));
    }
    if let Some(path) = resolved_root_string(ctx, params.path.as_deref()) {
        parts.push(format!("root={path}"));
    }
    if let Some(glob) = normalized_agentgrep_glob(params.glob.as_deref()) {
        parts.push(format!("glob={glob}"));
    }
    if let Some(file_type) = params.file_type.as_deref() {
        parts.push(format!("type={file_type}"));
    }
    if params.paths_only.unwrap_or(false) {
        parts.push("paths_only=true".to_string());
    }
    if context_json_path.is_some() {
        parts.push("context_json=true".to_string());
    }
    parts.join(" ")
}
