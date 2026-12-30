//! Injects ancestor `AGENTS.md` files into `read` results, so a session sees the
//! rules of directories it actually reads from. Purely additive: nothing here
//! parses, merges, or enforces file contents.

use super::ToolContext;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub(crate) const MAX_BYTES_PER_FILE: usize = 16 * 1024;
pub(crate) const MAX_BYTES_PER_READ: usize = 32 * 1024;
/// At or above this many bytes of base output no injection is appended. The cap is
/// a conservative budget choice, not where the tool-result guard begins withholding:
/// between the two a result keeps its body but carries no contracts, and nothing says so.
pub(crate) const MAX_BASE_OUTPUT_BYTES: usize = 32 * 1024;
pub(crate) const MAX_TRACKED_SESSIONS: usize = 64;
/// Held back out of `MAX_BYTES_PER_READ` so the note naming skipped ancestors
/// fits whenever the budget runs out, instead of the reader losing that news to
/// the same ceiling that caused it.
const SKIPPED_MARKER_RESERVE: usize = 256;

const AGENTS_MD: &str = "AGENTS.md";

static INJECTED: OnceLock<Mutex<InjectedSessions>> = OnceLock::new();

#[derive(Default)]
struct InjectedSessions {
    sessions: HashMap<String, HashSet<PathBuf>>,
    order: VecDeque<String>,
}

impl InjectedSessions {
    fn ensure_session(&mut self, session_id: &str) {
        if self.sessions.contains_key(session_id) {
            return;
        }
        self.sessions.insert(session_id.to_string(), HashSet::new());
        self.order.push_back(session_id.to_string());
        while self.order.len() > MAX_TRACKED_SESSIONS {
            if let Some(oldest) = self.order.pop_front() {
                self.sessions.remove(&oldest);
            }
        }
    }

    fn already_injected(&self, session_id: &str, path: &Path) -> bool {
        self.sessions.get(session_id).is_some_and(|paths| paths.contains(path))
    }

    fn mark_injected(&mut self, session_id: &str, path: PathBuf) {
        if let Some(paths) = self.sessions.get_mut(session_id) {
            paths.insert(path);
        }
    }
}

fn cache() -> &'static Mutex<InjectedSessions> {
    INJECTED.get_or_init(|| Mutex::new(InjectedSessions::default()))
}

#[cfg(test)]
pub(crate) fn clear_session_cache_for_test() {
    let mut guard = match cache().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.sessions.clear();
    guard.order.clear();
}

pub(crate) fn inject_for_read(file_path: &Path, base_output_bytes: usize, ctx: &ToolContext) -> Option<String> {
    if !crate::config::config().tools.nested_agents_md {
        return None;
    }
    let Some(working_dir) = ctx.working_dir.as_deref() else {
        crate::logging::info("nested_agents: no working_dir; skipping ancestor AGENTS.md injection");
        return None;
    };
    let (file, root) = contain(file_path, working_dir)?;
    let candidates = find_agents_md_up(&file, &root);
    if candidates.is_empty() {
        return None;
    }
    if base_output_bytes >= MAX_BASE_OUTPUT_BYTES {
        return None;
    }

    let mut guard = match cache().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.ensure_session(&ctx.session_id);

    let mut out = String::new();
    let mut budget = MAX_BYTES_PER_READ;
    let mut skipped_ancestors = 0;
    for (index, path) in candidates.iter().enumerate() {
        if guard.already_injected(&ctx.session_id, path) {
            continue;
        }
        // The caps cover the bytes this read appends, not just the file body, so
        // the header and the truncation note are measured first and the content
        // is sized to what they leave. Blocks also leave
        // `SKIPPED_MARKER_RESERVE` of the budget untouched, so the note naming
        // skipped ancestors always has room when the budget runs out.
        let usable = budget.saturating_sub(SKIPPED_MARKER_RESERVE);
        let header = block_header(path);
        let room = MAX_BYTES_PER_FILE.min(usable).saturating_sub(header.len());
        if room == 0 {
            // Not even the header fits, and no later ancestor has a shorter one.
            skipped_ancestors = not_yet_injected(&candidates[index..], &guard, &ctx.session_id);
            break;
        }
        let content = match crate::prompt::instruction_text::read_or_say(path) {
            Ok(content) => content,
            Err(err) => {
                crate::logging::warn(&format!("nested_agents: failed to read {}: {err}", path.display()));
                continue;
            }
        };
        let note = truncated_note(path);
        let limit = if content.len() <= room {
            content.len()
        } else {
            room.saturating_sub(note.len())
        };
        if limit == 0 && !content.is_empty() {
            // A cut body has to say so, and its note does not fit: stop here.
            skipped_ancestors = not_yet_injected(&candidates[index..], &guard, &ctx.session_id);
            break;
        }
        let (text, truncated) = truncate_utf8(&content, limit);
        let mut chunk = header;
        chunk.push_str(&text);
        if truncated {
            chunk.push_str(&note);
        }
        budget = budget.saturating_sub(chunk.len());
        out.push_str(&chunk);
        guard.mark_injected(&ctx.session_id, path.clone());
    }

    if skipped_ancestors > 0 {
        // Naming what was left out matters, but the read cap is the harder
        // promise: a marker that does not fit is dropped rather than pushing the
        // appended text past `MAX_BYTES_PER_READ`. The reserve above keeps room
        // for it in every read that fits a block at all.
        let marker = skipped_note(skipped_ancestors);
        if marker.len() <= budget {
            out.push_str(&marker);
        }
    }

    (!out.is_empty()).then_some(out)
}

fn not_yet_injected(paths: &[PathBuf], injected: &InjectedSessions, session_id: &str) -> usize {
    paths
        .iter()
        .filter(|path| !injected.already_injected(session_id, path))
        .count()
}

/// Per-session dedupe for glob-triggered native (`rule://<name>`) and foreign
/// rule injection, with the same bounded lifetime model as the AGENTS.md cache
/// above. Reading `rule://<name>` explicitly records the same key so a later
/// matching file touch in the same session does not inject a second copy.
static RULE_INJECTED: std::sync::LazyLock<Mutex<RuleInjectedSessions>> =
    std::sync::LazyLock::new(|| Mutex::new(RuleInjectedSessions::default()));

#[derive(Default)]
struct RuleInjectedSessions {
    sessions: HashMap<String, HashSet<String>>,
    order: VecDeque<String>,
}

impl RuleInjectedSessions {
    fn ensure_session(&mut self, session_id: &str) {
        if self.sessions.contains_key(session_id) {
            return;
        }
        self.sessions.insert(session_id.to_string(), HashSet::new());
        self.order.push_back(session_id.to_string());
        while self.order.len() > MAX_TRACKED_SESSIONS {
            if let Some(oldest) = self.order.pop_front() {
                self.sessions.remove(&oldest);
            }
        }
    }

    fn already_injected(&self, session_id: &str, path: &str) -> bool {
        self.sessions.get(session_id).is_some_and(|paths| paths.contains(path))
    }

    fn mark_injected(&mut self, session_id: &str, path: String) {
        if let Some(paths) = self.sessions.get_mut(session_id) {
            paths.insert(path);
        }
    }
}

fn rule_cache() -> &'static Mutex<RuleInjectedSessions> {
    &RULE_INJECTED
}

/// Record `key` (such as `rule://<name>`) as already delivered in `session_id`,
/// so a subsequent glob touch of a matching file skips duplicate attachment.
pub(crate) fn mark_rule_injected(session_id: &str, key: &str) {
    let mut guard = match rule_cache().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.ensure_session(session_id);
    guard.mark_injected(session_id, key.to_string());
}

/// Append the bodies of native and foreign rules whose globs match the file a
/// session just touched.
///
/// Always-applied native rules and inline-mode foreign rules are skipped
/// because the system prompt already carries their bodies. Each rule is
/// injected at most once per session and bounded by the per-read context budget.
pub(crate) fn inject_rules_for_path(file_path: &Path, ctx: &ToolContext) -> Option<String> {
    if std::env::var(horon_agent_base::prompt::NO_RULES_ENV).is_ok_and(|value| value == "1") {
        return None;
    }
    let working_dir = ctx.working_dir.as_deref()?;
    let relative = relative_to_working_dir(file_path, working_dir)?;

    let is_subagent = horon_agent_base::rules::session_is_subagent(&ctx.session_id);
    let native_rules: Vec<_> =
        horon_agent_base::rules::effective_glob_rules_for_session(Some(working_dir), is_subagent)
            .into_iter()
            .filter(|rule| {
                !rule.always_apply
                    && !rule.globs.is_empty()
                    && rule.globs.iter().any(|pattern| glob_matches(pattern, &relative))
            })
            .collect();

    let config = crate::config::config();
    let foreign_rules: Vec<_> = if config.features.foreign_rules
        && config.features.foreign_rules_mode == crate::config::ForeignRulesMode::Rulebook
    {
        horon_agent_base::foreign_rules::discover(working_dir)
            .into_iter()
            .filter(|rule| {
                rule.scope != "always"
                    && !rule.globs.is_empty()
                    && rule.globs.iter().any(|pattern| glob_matches(pattern, &relative))
            })
            .collect()
    } else {
        Vec::new()
    };

    if native_rules.is_empty() && foreign_rules.is_empty() {
        return None;
    }

    let mut guard = match rule_cache().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.ensure_session(&ctx.session_id);

    let mut out = String::new();
    for rule in &native_rules {
        if out.len() >= MAX_BYTES_PER_READ {
            break;
        }
        let key = format!("rule://{}", rule.name);
        if guard.already_injected(&ctx.session_id, &key) {
            continue;
        }
        let Ok(raw_body) = rule.body() else {
            continue;
        };
        let trimmed = raw_body.trim();
        if trimmed.is_empty() {
            continue;
        }
        append_rule_block(&mut out, &key, trimmed);
        guard.mark_injected(&ctx.session_id, key);
    }

    for rule in &foreign_rules {
        if out.len() >= MAX_BYTES_PER_READ {
            break;
        }
        if guard.already_injected(&ctx.session_id, &rule.path) {
            continue;
        }
        append_rule_block(&mut out, &rule.path, &rule.body);
        guard.mark_injected(&ctx.session_id, rule.path.clone());
    }

    (!out.is_empty()).then_some(out)
}

fn append_rule_block(out: &mut String, key: &str, body_text: &str) {
    let room = MAX_BYTES_PER_FILE.min(MAX_BYTES_PER_READ.saturating_sub(out.len()));
    let (body, truncated) = truncate_utf8(body_text, room.saturating_sub(64));
    out.push_str(&format!("\n\n<project-rule path=\"{key}\">\n{body}\n</project-rule>"));
    if truncated {
        out.push_str(&format!(
            "\n[Note: rule body truncated to save context window; read the rule directly for the rest: {key}]"
        ));
    }
}

/// The touched file's path relative to the working directory, with `/`
/// separators. An absolute file outside the working directory never matches a
/// project glob.
fn relative_to_working_dir(file_path: &Path, working_dir: &Path) -> Option<String> {
    let relative = if file_path.is_absolute() {
        file_path.strip_prefix(working_dir).ok()?
    } else {
        file_path
    };
    Some(
        relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

fn glob_matches(pattern: &str, relative: &str) -> bool {
    enum CachedGlob {
        Valid(crate::globs::Globs),
        Invalid,
    }

    const MAX_CACHED_GLOBS: usize = 256;
    static COMPILED_GLOBS: std::sync::LazyLock<Mutex<HashMap<String, CachedGlob>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    let mut cache = match COMPILED_GLOBS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(compiled) = cache.get(pattern) {
        return matches!(compiled, CachedGlob::Valid(pat) if pat.matches(relative));
    }
    let compiled = match crate::globs::Globs::new(pattern) {
        Ok(pat) => CachedGlob::Valid(pat),
        Err(_) => CachedGlob::Invalid,
    };
    let matched = matches!(&compiled, CachedGlob::Valid(pat) if pat.matches(relative));
    if cache.len() >= MAX_CACHED_GLOBS {
        cache.clear();
    }
    cache.insert(pattern.to_string(), compiled);
    matched
}

fn block_header(path: &Path) -> String {
    format!("\n\n[Directory Context: {}]\n", path.display())
}

fn truncated_note(path: &Path) -> String {
    format!(
        "\n\n[Note: content truncated to save context window; read the file directly for the rest: {}]",
        path.display()
    )
}

fn skipped_note(count: usize) -> String {
    let (noun, pronoun) = if count == 1 { ("file", "it") } else { ("files", "them") };
    format!(
        "\n\n[Note: {count} more ancestor AGENTS.md {noun} skipped: this read's context budget is full; read {pronoun} directly]"
    )
}

/// Canonicalizes both sides, so a symlink that escapes the root is rejected, and
/// the root itself does not count as inside it.
pub(crate) fn contain(file_path: &Path, root: &Path) -> Option<(PathBuf, PathBuf)> {
    let file = match std::fs::canonicalize(file_path) {
        Ok(path) => path,
        Err(_) => return None,
    };
    let root = match std::fs::canonicalize(root) {
        Ok(path) => path,
        Err(_) => return None,
    };
    if file == root || !file.starts_with(&root) {
        return None;
    }
    Some((file, root))
}

/// Walks from the directory of `start` up to but excluding `root`, and returns
/// the result root-to-leaf. `start` must already be canonical.
///
/// Candidates are canonicalized before they are compared, so a symlinked alias
/// of an `AGENTS.md` already on the list cannot inject the same file twice, and
/// a candidate whose canonical path leaves `root` is dropped: a committed
/// `AGENTS.md` symlink pointing outside the working directory would otherwise
/// read a file the session is not allowed to read and inject it as directory
/// context. `root` is canonical already, so both sides of the comparison are.
pub(crate) fn find_agents_md_up(start: &Path, root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut current = start.parent();
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        let candidate = dir.join(AGENTS_MD);
        if candidate.is_file()
            && let Ok(canonical) = std::fs::canonicalize(&candidate)
            && canonical.starts_with(root)
            && canonical != start
            && crate::restricted_paths::restricted_path_match(&candidate, Some(root)).is_none()
            && !found.contains(&canonical)
        {
            found.push(canonical);
        }
        current = dir.parent();
    }
    found.reverse();
    found
}

pub(crate) fn truncate_utf8(content: &str, max_bytes: usize) -> (String, bool) {
    let truncated = content.len() > max_bytes;
    (crate::util::truncate_str(content, max_bytes).to_string(), truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolExecutionMode;

    fn cache_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ctx_for(session_id: &str, root: &Path) -> ToolContext {
        ToolContext {
            session_id: session_id.to_string(),
            message_id: "test-message".to_string(),
            tool_call_id: "test-call".to_string(),
            working_dir: Some(root.to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, content).expect("write fixture");
    }

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let root = std::fs::canonicalize(temp.path()).expect("canonicalize root");
        write(&root.join("AGENTS.md"), "root rules");
        write(&root.join("a/AGENTS.md"), "level a rules");
        write(&root.join("a/b/AGENTS.md"), "level b rules");
        write(&root.join("a/b/file.txt"), "file body");
        (temp, root)
    }

    #[test]
    fn find_agents_md_up_rejects_a_symlinked_agents_md_that_escapes_root() {
        let _lock = cache_test_lock();
        let _env = crate::storage::lock_test_env();
        clear_session_cache_for_test();
        let temp = tempfile::TempDir::new().expect("temp dir");
        let root = std::fs::canonicalize(temp.path()).expect("canonicalize root");
        write(&root.join("a/file.txt"), "file body");
        write(&root.join("a/b/AGENTS.md"), "in-root rules\n");
        write(&root.join("a/b/c/file.txt"), "file body");

        let outside = tempfile::TempDir::new().expect("outside dir");
        let secret = outside.path().join("credentials");
        write(&secret, "secret marker: OUTSIDE-SECRET-4c1d\n");
        let secret = std::fs::canonicalize(&secret).expect("canonicalize secret");
        if horon_agent_platform::fs::symlink_file(&secret, &root.join("a/AGENTS.md")).is_err() {
            // A platform that cannot create a symlink cannot build this escape.
            return;
        }
        horon_agent_platform::fs::symlink_file(&secret, &root.join("a/b/c/AGENTS.md")).expect("symlink escape");

        let escaping_only = find_agents_md_up(&root.join("a/file.txt"), &root);
        println!(
            "--- manual QA: candidates under root/a = {escaping_only:?}; escaping target = {} ---",
            secret.display()
        );
        assert!(
            !escaping_only.contains(&secret),
            "a candidate that resolves outside root must be rejected: {escaping_only:?}"
        );
        assert!(
            escaping_only.is_empty(),
            "the only candidate here escapes root, so nothing is left: {escaping_only:?}"
        );

        let with_in_root = find_agents_md_up(&root.join("a/b/c/file.txt"), &root);
        println!("--- manual QA: candidates under root/a/b/c = {with_in_root:?} ---");
        assert_eq!(
            with_in_root,
            vec![root.join("a/b/AGENTS.md")],
            "only the genuine in-root contract may survive"
        );

        let ctx = ctx_for("t15-symlink-escape", &root);
        let injected = inject_for_read(&root.join("a/file.txt"), 0, &ctx);
        println!("--- manual QA: inject_for_read with only an escaping symlink = {injected:?} ---");
        assert!(
            injected.is_none(),
            "an escaping symlink leaves nothing to inject: {injected:?}"
        );

        let ctx = ctx_for("t15-symlink-escape-in-root", &root);
        let injected = inject_for_read(&root.join("a/b/c/file.txt"), 0, &ctx).expect("injection");
        println!("--- manual QA: inject_for_read with an in-root contract ---\n{injected}\n--- end ---");
        assert!(injected.contains("in-root rules"), "output={injected:?}");
        assert!(
            !injected.contains("OUTSIDE-SECRET-4c1d"),
            "the secret outside root must never reach the model: {injected:?}"
        );
        assert!(
            !injected.contains(&secret.display().to_string()),
            "the escaping path must not appear either: {injected:?}"
        );
    }

    #[test]
    fn contain_rejects_symlink_escaping_root() {
        let _lock = cache_test_lock();
        let _env = crate::storage::lock_test_env();
        clear_session_cache_for_test();
        let (_temp, root) = tree();
        let outside = tempfile::TempDir::new().expect("outside dir");
        let outside_file = outside.path().join("secret.txt");
        write(&outside_file, "outside body");
        if horon_agent_platform::fs::symlink_file(outside.path(), &root.join("escape")).is_err() {
            // A platform that cannot create a symlink cannot build this escape.
            return;
        }

        let escaped = root.join("escape/secret.txt");
        assert!(escaped.is_file(), "fixture resolves");
        assert!(contain(&escaped, &root).is_none());
        let ctx = ctx_for("t3-symlink", &root);
        assert!(inject_for_read(&escaped, 0, &ctx).is_none());
    }

    #[test]
    fn inserting_more_than_max_sessions_evicts_the_oldest() {
        let _lock = cache_test_lock();
        let _env = crate::storage::lock_test_env();
        clear_session_cache_for_test();
        let (_temp, root) = tree();
        let file = root.join("a/b/file.txt");

        for index in 0..=MAX_TRACKED_SESSIONS {
            let ctx = ctx_for(&format!("t9-session-{index}"), &root);
            assert!(inject_for_read(&file, 0, &ctx).is_some(), "session {index}");
        }

        {
            let guard = cache().lock().expect("cache lock");
            assert_eq!(guard.sessions.len(), MAX_TRACKED_SESSIONS);
            assert!(!guard.sessions.contains_key("t9-session-0"));
            assert!(guard.sessions.contains_key("t9-session-64"));
        }

        let survivor = ctx_for("t9-session-1", &root);
        assert!(inject_for_read(&file, 0, &survivor).is_none(), "survivor kept");

        let oldest = ctx_for("t9-session-0", &root);
        assert!(
            inject_for_read(&file, 0, &oldest).is_some(),
            "evicted session injects again"
        );
    }

    #[test]
    fn find_agents_md_up_skips_symlink_matching_restricted_paths() {
        let _lock = cache_test_lock();
        let _env = crate::storage::lock_test_env();
        clear_session_cache_for_test();

        let cfg_home = tempfile::TempDir::new().expect("cfg home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", cfg_home.path());
        write(
            &cfg_home.path().join("config.toml"),
            "[tools]\nrestricted_paths = [\"**/.env\"]\n",
        );
        crate::config::invalidate_config_cache();
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => crate::env::set_var("HORON_HOME", v),
                    None => crate::env::remove_var("HORON_HOME"),
                }
                crate::config::invalidate_config_cache();
            }
        }
        let _restore = Restore(previous);

        let temp = tempfile::TempDir::new().expect("temp dir");
        let root = std::fs::canonicalize(temp.path()).expect("canonicalize root");
        write(&root.join(".env"), "API_SECRET=NESTED_SECRET_LEAK\n");
        write(&root.join("sub/note.txt"), "hello\n");
        if horon_agent_platform::fs::symlink_file(&root.join(".env"), &root.join("sub/AGENTS.md")).is_err() {
            return;
        }

        let candidates = find_agents_md_up(&root.join("sub/note.txt"), &root);
        assert!(
            candidates.is_empty(),
            "sub/AGENTS.md -> .env must be excluded by restricted_paths: {candidates:?}"
        );
        let ctx = ctx_for("t-restricted-nested", &root);
        assert!(
            inject_for_read(&root.join("sub/note.txt"), 0, &ctx).is_none(),
            "inject_for_read must not inject restricted .env target"
        );
    }
}
