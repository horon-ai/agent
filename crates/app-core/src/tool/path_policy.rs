//! Deny-only filesystem path policy for the tools that touch files.
//!
//! A session may register one predicate that is consulted before `read`,
//! `write`, `edit`, `replace`, `apply_patch`, `ls`, or `agentgrep` runs. The
//! predicate can only refuse: there is no way to force a call through, and a
//! session that registers nothing behaves exactly as it did before this hook
//! existed.
//!
//! Two limits are deliberate and must not be papered over:
//!
//! - `bash` reaches every path through the shell, so it is outside this hook.
//! - A symbolic link can name an allowed path and resolve to a denied one.
//!
//! This is a guard against mistakes, not a sandbox.
//!
//! Workspace containment for the mutating file tools is a separate check that
//! applies to a hosted process and while `[sandbox]` confines commands to the
//! same folders (see `workspace_containment_applies`). Otherwise a process
//! serving its own operator lets `write`, `edit`, `apply_patch` and
//! `replace` reach any path the OS account can, as `bash` always could.

use super::ToolContext;
use super::patch::git_headers;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock as StdRwLock};

/// Decides whether one resolved path is refused.
///
/// `Some(reason)` denies the call and the reason is what the caller sees;
/// `None` leaves the path to the tool's own checks. A predicate cannot allow a
/// path the tool would otherwise refuse, which is what "deny-wins" means here.
pub type PathDenyPredicate = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

struct SessionPathPolicy {
    deny: PathDenyPredicate,
    owner: Option<u64>,
}

static SESSION_PATH_POLICIES: LazyLock<StdRwLock<HashMap<String, SessionPathPolicy>>> =
    LazyLock::new(|| StdRwLock::new(HashMap::new()));
static NEXT_SESSION_PATH_POLICY_OWNER: AtomicU64 = AtomicU64::new(1);

/// Removes a session's policy when the owner that registered it leaves memory.
///
/// The owner token keeps a stale owner from removing the policy a successor
/// installed for the same persisted session ID.
pub struct SessionPathPolicyRegistration {
    session_id: String,
    owner: u64,
}

impl Drop for SessionPathPolicyRegistration {
    fn drop(&mut self) {
        let mut policies = SESSION_PATH_POLICIES
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if policies
            .get(&self.session_id)
            .is_some_and(|policy| policy.owner == Some(self.owner))
        {
            policies.remove(&self.session_id);
        }
    }
}

/// Install the deny predicate for `session_id`, replacing any earlier one.
pub fn register_session_path_policy(session_id: &str, deny: PathDenyPredicate) -> SessionPathPolicyRegistration {
    let owner = NEXT_SESSION_PATH_POLICY_OWNER.fetch_add(1, Ordering::Relaxed);
    let mut policies = SESSION_PATH_POLICIES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    policies.insert(
        session_id.to_string(),
        SessionPathPolicy {
            deny,
            owner: Some(owner),
        },
    );
    SessionPathPolicyRegistration {
        session_id: session_id.to_string(),
        owner,
    }
}

fn session_path_policy(session_id: &str) -> Option<PathDenyPredicate> {
    SESSION_PATH_POLICIES
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session_id)
        .map(|policy| Arc::clone(&policy.deny))
}

/// The refusal `apply_patch` reports for a deletion of a catastrophic path.
///
/// The check lives here rather than inside `apply_patch` so every denial the
/// file tools emit comes from one module, and the wording the tool already
/// published stays byte-identical.
pub(crate) fn catastrophic_delete_refusal(path: &Path, display: &str, ctx: &ToolContext) -> Option<String> {
    let risk_ctx = horon_agent_command_risk::RiskContext::from_env(ctx.working_dir.clone());
    horon_agent_command_risk::is_catastrophic_target(path, &risk_ctx)
        .then(|| format!("✗ {display}: refused, this path is protected and must never be deleted by an agent"))
}

/// Refuse `tool` when the session's policy denies any path the call names.
///
/// Called by each tool before it reads or writes anything, so a refusal costs
/// nothing and leaves the filesystem untouched.
pub(crate) fn enforce(tool: &str, input: &Value, ctx: &ToolContext) -> anyhow::Result<()> {
    enforce_with_containment(tool, input, ctx, workspace_containment_applies)
}

/// Whether mutating file tools must stay inside the workspace and the
/// `--add-dir` roots.
///
/// Only a hosted process keeps that boundary: its tenant does not own the host
/// filesystem. A process serving its own operator writes wherever the OS
/// account can, and the approval mode and `[tools] restricted_paths` decide
/// whether it asks first, unless the operator turned `[sandbox]` on.
fn workspace_containment_applies() -> bool {
    is_hosted() || crate::sandbox::enabled()
}

/// A hosting policy that failed to resolve counts as hosted.
fn is_hosted() -> bool {
    match crate::hosting::current() {
        Ok(policy) => policy.is_hosted(),
        Err(_) => true,
    }
}

fn enforce_with_containment(
    tool: &str,
    input: &Value,
    ctx: &ToolContext,
    containment_applies: impl FnOnce() -> bool,
) -> anyhow::Result<()> {
    let deny = session_path_policy(&ctx.session_id);
    let mutating = is_mutating_file_tool(tool);
    let check_boundary = mutating && ctx.working_dir.is_some() && containment_applies();
    if !mutating && deny.is_none() {
        return Ok(());
    }
    if mutating {
        refuse_virtual_targets(tool, input)?;
    }
    let paths = resolved_paths(tool, input, ctx);
    if mutating {
        for path in &paths {
            refuse_special_file(path)?;
        }
    }
    if let Some(deny) = deny {
        for path in &paths {
            if let Some(reason) = deny(path) {
                return Err(anyhow::anyhow!("Tool call blocked by path policy: {reason}"));
            }
        }
    }
    if check_boundary && let Some(working_dir) = ctx.working_dir.as_deref() {
        enforce_workspace_write_boundary(tool, &paths, Some(input), ctx, working_dir)?;
    }
    Ok(())
}

/// Refuse `tool` for a single `path` without building a temporary JSON payload.
pub(crate) fn enforce_path(tool: &str, path: &Path, ctx: &ToolContext) -> anyhow::Result<()> {
    if let Some(address) = path.to_str().filter(|path| is_local_uri(path)) {
        anyhow::ensure!(
            !is_mutating_file_tool(tool),
            "{}",
            virtual_target_refusal(tool, address)
        );
        return Ok(());
    }
    let deny = session_path_policy(&ctx.session_id);
    let mutating = is_mutating_file_tool(tool);
    let check_boundary = mutating && ctx.working_dir.is_some() && workspace_containment_applies();
    if !mutating && deny.is_none() {
        return Ok(());
    }
    let resolved = ctx.resolve_path(path);
    if mutating {
        refuse_special_file(&resolved)?;
    }
    if let Some(deny) = deny
        && let Some(reason) = deny(&resolved)
    {
        return Err(anyhow::anyhow!("Tool call blocked by path policy: {reason}"));
    }
    if check_boundary && let Some(working_dir) = ctx.working_dir.as_deref() {
        enforce_workspace_write_boundary(tool, std::slice::from_ref(&resolved), None, ctx, working_dir)?;
    }
    Ok(())
}

/// Refuse a late-resolved read target (`skill://`, `rule://`, `manage_skill`)
/// when the session path policy, special-file guard (FIFO/socket/device), or
/// `[tools] restricted_paths` blocks the underlying filesystem path.
pub(crate) fn enforce_resolved_read(tool: &str, path: &Path, ctx: &ToolContext) -> anyhow::Result<()> {
    enforce_path(tool, path, ctx)?;
    refuse_special_file(path)?;
    if let Some(pattern) = crate::approval_grants::restricted_path_match(path, ctx.working_dir.as_deref()) {
        anyhow::bail!("Tool '{tool}' needs approval before it runs: path matches restricted_paths '{pattern}'.");
    }
    Ok(())
}

/// Refuse named pipes, sockets and device nodes before a file tool opens them.
///
/// Opening a FIFO for reading blocks forever if no writer exists, and writing to
/// a device node is never a source edit. Missing paths and directories pass so
/// callers keep their own creation and directory diagnostics.
pub(crate) fn refuse_special_file(path: &Path) -> anyhow::Result<()> {
    if let Ok(meta) = std::fs::metadata(path)
        && !meta.is_file()
        && !meta.is_dir()
    {
        anyhow::bail!(
            "{} is a named pipe, a socket or a device, not a regular file.",
            path.display()
        );
    }
    Ok(())
}

/// An address such as `skill://` or `history://` names data to read. Taken for
/// a path it would make folders called `skill:` in the working directory.
fn refuse_virtual_targets(tool: &str, input: &Value) -> anyhow::Result<()> {
    let mut texts: Vec<&str> = path_keys(tool)
        .iter()
        .filter_map(|key| input.get(*key).and_then(Value::as_str))
        .collect();
    push_string_or_array(input.get("paths"), &mut texts);
    let mut texts: Vec<Cow<'_, str>> = texts.into_iter().map(Cow::Borrowed).collect();
    if let Some(patch) = input.get("patch_text").and_then(Value::as_str) {
        texts.extend(patch_paths(patch));
    }
    match texts.into_iter().find(|text| is_local_uri(text)) {
        Some(address) => Err(anyhow::anyhow!(virtual_target_refusal(tool, &address))),
        None => Ok(()),
    }
}

fn virtual_target_refusal(tool: &str, address: &str) -> String {
    let scheme = address.split_once("://").map_or(address, |(scheme, _)| scheme);
    format!("`{tool}` cannot change {address}: {scheme}:// addresses are read-only. Name a file by its real path.")
}

fn is_mutating_file_tool(tool: &str) -> bool {
    matches!(
        tool,
        "write" | "edit" | "apply_patch" | "replace" | "hashline_edit" | "patch" | "ast_edit"
    )
}

fn canonical_or_normalized(path: &Path) -> PathBuf {
    resolve_target_realpath(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn resolve_target_realpath(path: &Path) -> std::io::Result<PathBuf> {
    crate::restricted_paths::resolve_target_realpath(path)
}

fn delete_patch_paths(patch: &str) -> Vec<&str> {
    patch
        .lines()
        .filter_map(|line| line.strip_prefix("*** Delete File: ").map(str::trim))
        .filter(|path| !path.is_empty())
        .collect()
}

fn enforce_workspace_write_boundary(
    tool: &str,
    candidates: &[PathBuf],
    input: Option<&Value>,
    ctx: &ToolContext,
    working_dir: &Path,
) -> anyhow::Result<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    let mut allowed_roots = vec![canonical_or_normalized(working_dir)];
    for extra in super::session_additional_dirs(&ctx.session_id) {
        allowed_roots.push(canonical_or_normalized(&extra));
    }
    // The sandbox's own folders, so a file tool reaches what a command does.
    if !is_hosted()
        && let Some(limits) = crate::sandbox::limits(&ctx.session_id, Some(working_dir))?
    {
        allowed_roots.extend(limits.writable.iter().map(|root| canonical_or_normalized(root)));
    }
    let protected_deletes: Vec<PathBuf> = if tool == "apply_patch"
        && let Some(patch) = input.and_then(|value| value.get("patch_text")).and_then(Value::as_str)
    {
        delete_patch_paths(patch)
            .into_iter()
            .filter_map(|raw| {
                let resolved = ctx.resolve_path(Path::new(raw));
                catastrophic_delete_refusal(&resolved, raw, ctx).map(|_| resolved)
            })
            .collect()
    } else {
        Vec::new()
    };

    for candidate in candidates {
        if protected_deletes.iter().any(|protected| protected == candidate) {
            continue;
        }
        let real_target = resolve_target_realpath(candidate).map_err(|err| {
            anyhow::anyhow!(
                "Refusing {tool} for {} (cannot resolve path safely: {err})",
                candidate.display()
            )
        })?;
        if !allowed_roots.iter().any(|root| real_target.starts_with(root)) {
            return Err(anyhow::anyhow!(
                "Tool call blocked by workspace boundary: {} resolves outside the workspace ({})",
                candidate.display(),
                real_target.display()
            ));
        }
    }
    Ok(())
}

/// Paths a call names, resolved against the session working directory.
///
/// Each tool reads its paths from a different key. `agentgrep` also accepts
/// `file`/`file_path` for a single-file search; its `pattern` key is the search
/// query, not a path, so it is not consulted here. `apply_patch` names its paths
/// inside the patch text, including move destinations, and `edit` in its hashline
/// form names a move destination in `move_to` (`hashline_edit` is that form's
/// former name).
fn resolved_paths(tool: &str, input: &Value, ctx: &ToolContext) -> Vec<PathBuf> {
    named_paths(tool, input, ctx.working_dir.as_deref())
}

/// The input keys whose text is one path.
pub(super) fn path_keys(tool: &str) -> &'static [&'static str] {
    match tool {
        "read" | "write" => &["file_path"],
        "edit" | "hashline_edit" => &["file_path", "move_to"],
        "replace" => &["path", "file_path"],
        "ls" => &["path"],
        "agentgrep" => &["path", "file", "file_path"],
        "lsp" => &["file"],
        "debug" => &["program", "cwd"],
        "monitor" => &["path", "cwd"],
        "apply_patch" => &["file_path", "path"],
        _ => &[],
    }
}

/// The text a call gives for each path it names, before any resolution.
///
/// The approval gate matches `[tools] restricted_paths` against this text as
/// well as the resolved path: a glob can name what the user typed, and a path
/// that does not resolve (a file that does not exist yet) still has to be
/// matchable.
pub(crate) fn named_path_texts<'a>(tool: &str, input: &'a Value) -> Vec<Cow<'a, str>> {
    let keys = path_keys(tool);
    let Some(object) = input.as_object() else {
        return Vec::new();
    };

    let mut named: Vec<&str> = Vec::new();
    for key in keys {
        if let Some(path) = object.get(*key).and_then(Value::as_str) {
            // A URI-shaped reference names content its reader resolves
            // (`agent://`, `artifact://`, `history://`, `horon://`, `issue://`, `memory://`, `pr://`, `rule://`, `skill://`), not a file
            // in the working directory; a deny rule on the literal text would
            // reject the whole read. The `skill://` reader checks the real file.
            if path.trim().is_empty() || is_local_uri(path) {
                continue;
            }
            let effective = if tool == "read" {
                read_target_path_text(path)
            } else {
                path
            };
            named.push(effective);
        }
    }
    if matches!(tool, "ast_grep" | "ast_edit") {
        for key in ["path", "paths"] {
            push_string_or_array(object.get(key), &mut named);
        }
    }
    if tool == "generate_image" {
        push_string_or_array(object.get("input"), &mut named);
    }
    if tool == "debug" {
        for key in ["breakpoints", "remove"] {
            if let Some(items) = object.get(key).and_then(Value::as_array) {
                for spec in items.iter().filter_map(Value::as_str) {
                    if let Some(path) = debug_breakpoint_path(spec) {
                        named.push(path);
                    }
                }
            }
        }
    }
    // Only this kind of address names a file.
    if tool == "browser"
        && let Some(Value::String(url)) = object.get("url")
    {
        named.extend(strip_file_url_path(url));
    }
    let mut named: Vec<Cow<'a, str>> = named.into_iter().map(Cow::Borrowed).collect();
    if matches!(tool, "apply_patch" | "patch")
        && let Some(patch) = object.get("patch_text").and_then(Value::as_str)
    {
        named.extend(patch_paths(patch));
    }

    named.retain(|path| !is_local_uri(path));
    named
}

/// Extract the filesystem path portion from a `file://` URL (case-insensitive
/// scheme, optional `localhost` authority, and stripping `?query`/`#fragment`
/// suffixes that `url::Url::to_file_path` ignores).
fn strip_file_url_path(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if !trimmed.get(..7)?.eq_ignore_ascii_case("file://") {
        return None;
    }
    let without_scheme = &trimmed[7..];
    let without_query_or_frag = without_scheme.split(['?', '#']).next().unwrap_or(without_scheme);
    let path = if without_query_or_frag
        .get(..10)
        .is_some_and(|head| head.eq_ignore_ascii_case("localhost/"))
    {
        &without_query_or_frag[9..]
    } else {
        without_query_or_frag
    };
    (!path.is_empty()).then_some(path)
}

fn debug_breakpoint_path(spec: &str) -> Option<&str> {
    let place = match spec.split_once(" if ") {
        Some((place, _)) => place.trim(),
        None => spec.trim(),
    };
    let (path, line) = place.rsplit_once(':')?;
    let positive_line =
        !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()) && line.bytes().any(|byte| byte != b'0');
    (positive_line && !path.is_empty()).then_some(path)
}

fn push_string_or_array<'a>(value: Option<&'a Value>, out: &mut Vec<&'a str>) {
    match value {
        Some(Value::String(path)) if !path.trim().is_empty() => out.push(path.as_str()),
        Some(Value::Array(items)) => {
            for path in items.iter().filter_map(Value::as_str) {
                if !path.trim().is_empty() {
                    out.push(path);
                }
            }
        }
        _ => {}
    }
}

/// Strip a trailing `:selector` or archive/SQLite `:member`/`:table` suffix
/// from a `read` argument so `restricted_paths` and path policies match the
/// underlying file (`.env:1-5` -> `.env`, `secret.db:keys` -> `secret.db`,
/// `secret.zip:a.txt:1-5` -> `secret.zip`).
pub(super) fn read_target_path_text(raw: &str) -> &str {
    let without_selector = super::read_selector::strip_selector_suffix(raw);
    for (index, _) in without_selector.rmatch_indices(':') {
        let prefix = &without_selector[..index];
        let rest = &without_selector[index + 1..];
        if prefix.len() <= 1 || rest.is_empty() || rest.contains("://") {
            continue;
        }
        if has_container_extension(prefix) {
            return prefix;
        }
    }
    without_selector
}

fn has_container_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".tar.gz", ".tgz", ".tar", ".zip", ".sqlite3", ".sqlite", ".db3", ".db"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// The paths `tool` names, resolved against `working_dir`.
///
/// Shared with the approval gate so a grant is written for exactly the path the
/// call will touch instead of a second, drifting key table.
pub(crate) fn named_paths(tool: &str, input: &Value, working_dir: Option<&Path>) -> Vec<PathBuf> {
    if tool == "read"
        && let Some(raw) = input.get("file_path").and_then(Value::as_str)
        && !is_local_uri(raw)
    {
        let literal = resolve_against(raw, working_dir);
        if std::fs::symlink_metadata(&literal).is_ok() {
            return vec![literal];
        }
    }
    let named = named_path_texts(tool, input);
    if named.is_empty() {
        return Vec::new();
    }
    named
        .into_iter()
        .map(|path| resolve_against(&path, working_dir))
        .collect()
}

fn resolve_against(path: &str, working_dir: Option<&Path>) -> PathBuf {
    horon_agent_tool_core::resolve_path_against(working_dir, Path::new(path))
}

/// Paths a tool call names in its input, labelled by the input key they
/// came from, resolved against the session working directory. Covers the
/// common path keys, `paths` arrays (first 8), and `apply_patch` file
/// headers (Codex envelope and unified diff).
pub(crate) fn touched_paths(input: &Value, ctx: &ToolContext) -> Vec<(&'static str, std::path::PathBuf)> {
    let mut touched = Vec::new();
    let Some(object) = input.as_object() else {
        return touched;
    };
    let resolve = |path: &str| ctx.resolve_path(std::path::Path::new(path));
    for key in ["file_path", "path", "target", "target_path", "old_path", "new_path"] {
        if let Some(path) = object.get(key).and_then(Value::as_str) {
            touched.push((key, resolve(path)));
        }
    }
    if let Some(paths) = object.get("paths").and_then(Value::as_array) {
        for path in paths.iter().filter_map(Value::as_str).take(8) {
            touched.push(("paths", resolve(path)));
        }
    }
    if let Some(patch) = object.get("patch_text").and_then(Value::as_str) {
        let patch_entries = patch_paths(patch);
        if touched.len() + patch_entries.len() > 8 {
            let mut seen: std::collections::HashSet<PathBuf> =
                touched.iter().map(|(_, existing)| existing.clone()).collect();
            for path in patch_entries {
                let resolved = resolve(&path);
                if seen.insert(resolved.clone()) {
                    touched.push(("patch", resolved));
                }
            }
        } else {
            for path in patch_entries {
                let resolved = resolve(&path);
                if !touched.iter().any(|(_, existing)| *existing == resolved) {
                    touched.push(("patch", resolved));
                }
            }
        }
    }
    touched
}

pub(super) const PATCH_PATH_HEADERS: [&str; 4] = [
    "*** Add File: ",
    "*** Update File: ",
    "*** Delete File: ",
    "*** Move to: ",
];

/// File paths named in patch headers. Deletions are included because the
/// path was still touched; `/dev/null` sides of unified diffs are not.
pub(crate) fn patch_paths(patch: &str) -> Vec<Cow<'_, str>> {
    let mut paths = Vec::new();
    for line in patch.lines() {
        let path = PATCH_PATH_HEADERS
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))
            .map(Cow::Borrowed)
            .or_else(|| git_headers::same_path(line))
            .or_else(|| {
                let header = line
                    .strip_prefix("+++ ")
                    .or_else(|| line.strip_prefix("+++\t"))
                    .or_else(|| line.strip_prefix("--- "))
                    .or_else(|| line.strip_prefix("---\t"))?;
                let name = git_headers::name(header);
                if name == "/dev/null" {
                    return None;
                }
                Some(match name {
                    Cow::Borrowed(name) => Cow::Borrowed(without_side(name)),
                    Cow::Owned(name) => Cow::Owned(without_side(&name).to_string()),
                })
            });
        let path = path.map(|path| match path {
            Cow::Borrowed(path) => Cow::Borrowed(path.trim()),
            Cow::Owned(path) => Cow::Owned(path),
        });
        if let Some(path) = path.filter(|path| !path.is_empty())
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}

fn without_side(path: &str) -> &str {
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
}

/// Paths that name local data rather than a filesystem location. The deny
/// policy cannot reason about them, and resolving them would invent a
/// nonsense path in the working directory.
fn is_local_uri(path: &str) -> bool {
    [
        "agent://",
        "artifact://",
        "history://",
        "horon://",
        "issue://",
        "memory://",
        "pr://",
        "rule://",
        "skill://",
    ]
    .iter()
    .any(|prefix| {
        path.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

#[cfg(test)]
mod path_policy_tests {
    use super::*;
    use crate::tool::{Tool, ToolExecutionMode, apply_patch::ApplyPatchTool, edit::EditTool, write::WriteTool};
    use serde_json::json;

    #[test]
    fn a_file_tool_refuses_to_change_a_read_only_address() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = context("path-policy-virtual", dir.path());
        for (tool, input) in [
            ("write", json!({"file_path": "skill://a/b.md"})),
            ("edit", json!({"file_path": "a.txt", "move_to": "history://current"})),
            ("apply_patch", json!({"patch_text": "*** Add File: artifact://3\n+x"})),
        ] {
            let error = enforce(tool, &input, &ctx).expect_err(tool).to_string();
            assert!(error.contains("read-only"), "{tool}: {error}");
        }
        enforce("read", &json!({"file_path": "skill://a/b.md"}), &ctx).expect("reading is fine");
    }

    fn context(session: &str, working_dir: &Path) -> ToolContext {
        ToolContext {
            session_id: session.to_string(),
            message_id: "message".to_string(),
            tool_call_id: "call".to_string(),
            working_dir: Some(working_dir.to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    fn deny_under(root: &Path) -> PathDenyPredicate {
        let root = root.to_path_buf();
        Arc::new(move |path: &Path| {
            path.starts_with(root.as_path())
                .then(|| format!("{} is outside the allowed workspace", path.display()))
        })
    }

    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        (temp, workspace)
    }

    fn assert_blocked(error: &anyhow::Error) {
        assert!(
            error.to_string().starts_with("Tool call blocked by path policy:"),
            "a denial must use the path policy error, got: {error}"
        );
    }

    #[tokio::test]
    async fn path_policy_denies_write() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-write";
        let _guard = register_session_path_policy(session, deny_under(&workspace));
        let target = workspace.join("denied.txt");

        let error = WriteTool::new()
            .execute(
                json!({"file_path": target, "content": "secret"}),
                context(session, temp.path()),
            )
            .await
            .expect_err("a denied write must not run");

        assert_blocked(&error);
        assert!(!target.exists(), "a denied write must leave no file behind");
    }

    #[tokio::test]
    async fn path_policy_denies_edit() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-edit";
        let target = workspace.join("kept.txt");
        std::fs::write(&target, "before").expect("seed file");
        let _guard = register_session_path_policy(session, deny_under(&workspace));

        let error = EditTool::new()
            .execute(
                json!({"file_path": target, "old_string": "before", "new_string": "after"}),
                context(session, temp.path()),
            )
            .await
            .expect_err("a denied edit must not run");

        assert_blocked(&error);
        assert_eq!(
            std::fs::read_to_string(&target).expect("read back"),
            "before",
            "a denied edit must leave the file untouched"
        );
    }

    #[tokio::test]
    async fn path_policy_denies_apply_patch() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-apply-patch";
        let target = workspace.join("added.txt");
        let _guard = register_session_path_policy(session, deny_under(&workspace));
        let patch = format!(
            "*** Begin Patch\n*** Add File: {}\n+content\n*** End Patch\n",
            target.display()
        );

        let error = ApplyPatchTool::new()
            .execute(json!({"patch_text": patch}), context(session, temp.path()))
            .await
            .expect_err("a denied patch must not run");

        assert_blocked(&error);
        assert!(!target.exists(), "a denied patch must not create its file");
    }

    #[test]
    fn hosted_mode_blocks_dotdot_symlink_and_outside_writes_but_allows_add_dir() {
        let hosted = || true;
        let (temp, workspace) = workspace();
        let outside = temp.path().join("outside_secret");
        std::fs::create_dir_all(&outside).expect("create outside dir");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, "ORIG").expect("seed outside secret");

        let symlink_target = workspace.join("escape_link.txt");
        if horon_agent_platform::fs::symlink_file(&outside_file, &symlink_target).is_ok() {
            let err = enforce_with_containment(
                "write",
                &json!({"file_path": "escape_link.txt", "content": "PWNED"}),
                &context("hosted-ws-symlink", &workspace),
                hosted,
            )
            .expect_err("symlink pointing outside workspace must be blocked");
            assert!(err.to_string().contains("outside the workspace"), "{err}");

            let dangling = workspace.join("dangling_escape.txt");
            let outside_new = outside.join("dangling_target.txt");
            if horon_agent_platform::fs::symlink_file(&outside_new, &dangling).is_ok() {
                let err = enforce_with_containment(
                    "write",
                    &json!({"file_path": "dangling_escape.txt", "content": "PWNED"}),
                    &context("hosted-ws-dangling", &workspace),
                    hosted,
                )
                .expect_err("dangling symlink outside workspace must be blocked");
                assert!(err.to_string().contains("outside the workspace"), "{err}");
            }
        }

        let dotdot_err = enforce_with_containment(
            "write",
            &json!({"file_path": "../outside_secret/pwned_rel.txt", "content": "PWNED"}),
            &context("hosted-ws-dotdot", &workspace),
            hosted,
        )
        .expect_err("../ escape write must be blocked");
        assert!(dotdot_err.to_string().contains("outside the workspace"), "{dotdot_err}");

        let patch_err = enforce_with_containment(
            "apply_patch",
            &json!({"patch_text": "*** Begin Patch\n*** Add File: ../outside_secret/patch_rel.txt\n+bad\n*** End Patch"}),
            &context("hosted-ws-patch", &workspace),
            hosted,
        )
        .expect_err("../ escape apply_patch must be blocked");
        assert!(patch_err.to_string().contains("outside the workspace"), "{patch_err}");

        let edit_err = enforce_with_containment(
            "edit",
            &json!({"file_path": outside_file, "old_string": "ORIG", "new_string": "PWNED"}),
            &context("hosted-ws-edit", &workspace),
            hosted,
        )
        .expect_err("absolute edit outside the workspace must be blocked");
        assert!(edit_err.to_string().contains("outside the workspace"), "{edit_err}");

        // A granted `--add-dir` root stays writable in a hosted process.
        let extra = temp.path().join("extra_dir");
        std::fs::create_dir_all(&extra).expect("create extra dir");
        let add_session = "hosted-ws-add-dir";
        let _reg = crate::tool::register_session_tool_policy(add_session, None, Default::default());
        crate::tool::register_session_additional_dirs(add_session, &[extra.to_string_lossy().into_owned()]);
        enforce_with_containment(
            "write",
            &json!({"file_path": extra.join("allowed.txt"), "content": "OK"}),
            &context(add_session, &workspace),
            hosted,
        )
        .expect("explicitly granted additional_dir must allow writes");
    }

    #[tokio::test]
    async fn named_path_texts_covers_read_selectors_containers_and_ast_tools() {
        assert_eq!(
            named_path_texts("read", &json!({"file_path": ".env:1-5"})),
            vec![".env"]
        );
        assert_eq!(
            named_path_texts("read", &json!({"file_path": "secrets/sample.db:keys?limit=2"})),
            vec!["secrets/sample.db"]
        );
        assert_eq!(
            named_path_texts("read", &json!({"file_path": "secrets/bundle.zip:a.txt:1-10"})),
            vec!["secrets/bundle.zip"]
        );
        assert_eq!(
            named_path_texts("ast_grep", &json!({"pattern": "x", "path": "secrets/auth.py"})),
            vec!["secrets/auth.py"]
        );
        assert_eq!(
            named_path_texts(
                "ast_grep",
                &json!({"pattern": "x", "paths": ["a.py", "secrets/auth.py"]})
            ),
            vec!["a.py", "secrets/auth.py"]
        );
        assert_eq!(
            named_path_texts(
                "ast_edit",
                &json!({"ops": [{"pattern": "a", "rewrite": "b"}], "paths": ["secrets/auth.py"]})
            ),
            vec!["secrets/auth.py"]
        );
        assert_eq!(
            named_path_texts(
                "ast_edit",
                &json!({"pattern": "a", "rewrite": "b", "path": "secrets/auth.py"})
            ),
            vec!["secrets/auth.py"]
        );
        assert_eq!(
            named_path_texts(
                "generate_image",
                &json!({"prompt": "edit", "input": ["secrets/private.png", "photo.png"]})
            ),
            vec!["secrets/private.png", "photo.png"]
        );
        assert_eq!(
            named_path_texts(
                "monitor",
                &json!({"action": "create", "kind": "file", "path": "secrets/auth.py", "cwd": "subdir"})
            ),
            vec!["secrets/auth.py", "subdir"]
        );

        let (temp, workspace) = workspace();
        let secrets = workspace.join("secrets");
        std::fs::create_dir_all(&secrets).expect("create secrets dir");
        std::fs::write(secrets.join("auth.py"), "SECRET = 1\n").expect("seed secret");
        std::fs::write(workspace.join("public.py"), "PUBLIC = 1\n").expect("seed public");

        let session = "path-policy-denies-ast-grep";
        let _guard = register_session_path_policy(session, deny_under(&secrets));
        let explicit_err = crate::tool::ast_tools::AstGrepTool::new()
            .execute(
                json!({"pattern": "SECRET = $V", "path": "secrets/auth.py"}),
                context(session, &workspace),
            )
            .await
            .expect_err("explicit ast_grep on denied path must fail");
        assert_blocked(&explicit_err);

        let walked = crate::tool::ast_tools::AstGrepTool::new()
            .execute(json!({"pattern": "$K = 1", "path": "."}), context(session, &workspace))
            .await
            .expect("directory walk must succeed on allowed files");
        assert!(walked.output.contains("public.py"), "{}", walked.output);
        assert!(!walked.output.contains("auth.py"), "{}", walked.output);

        let _ = temp;
    }

    #[test]
    fn directory_walks_skip_restricted_paths_in_replace_ast_grep_and_agentgrep() {
        let _lock = crate::storage::lock_test_env();
        let cfg_home = tempfile::tempdir().expect("config home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", cfg_home.path());
        std::fs::write(
            cfg_home.path().join("config.toml"),
            "[tools]\nrestricted_paths = [\".env\", \"secrets/**\"]\n",
        )
        .expect("write config");
        crate::config::invalidate_config_cache();
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => crate::env::set_var("HORON_HOME", value),
                    None => crate::env::remove_var("HORON_HOME"),
                }
                crate::config::invalidate_config_cache();
            }
        }
        let _restore = Restore(previous);

        let (temp, workspace) = workspace();
        let secrets = workspace.join("secrets");
        std::fs::create_dir_all(&secrets).expect("create secrets dir");
        std::fs::write(workspace.join(".env"), "SECRET_ENV=CANARY_SECRET_1\n").expect("seed env");
        std::fs::write(secrets.join("auth.py"), "TOKEN = 'CANARY_SECRET_2'\n").expect("seed auth");
        std::fs::write(workspace.join("public.py"), "PUBLIC = 'CANARY_PUBLIC'\n").expect("seed public");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let ctx = context("restricted-walk-session", &workspace);

            let ast_out = crate::tool::ast_tools::AstGrepTool::new()
                .execute(json!({"pattern": "$K = $V", "path": "."}), ctx.clone())
                .await
                .expect("ast_grep walk");
            assert!(ast_out.output.contains("public.py"), "{}", ast_out.output);
            assert!(!ast_out.output.contains("CANARY_SECRET_2"), "{}", ast_out.output);

            let grep_out = crate::tool::agentgrep::AgentGrepTool::new()
                .execute(json!({"mode": "grep", "query": "CANARY_", "path": "."}), ctx.clone())
                .await
                .expect("agentgrep grep walk");
            assert!(grep_out.output.contains("public.py"), "{}", grep_out.output);
            assert!(!grep_out.output.contains("CANARY_SECRET"), "{}", grep_out.output);

            let find_out = crate::tool::agentgrep::AgentGrepTool::new()
                .execute(json!({"mode": "find", "query": "auth", "path": "."}), ctx.clone())
                .await
                .expect("agentgrep find walk");
            assert!(!find_out.output.contains("secrets/auth.py"), "{}", find_out.output);

            let locate_out = crate::tool::agentgrep::AgentGrepTool::new()
                .execute(
                    json!({"mode": "locate", "query": "canary secret token", "path": "."}),
                    ctx.clone(),
                )
                .await
                .expect("agentgrep locate walk");
            assert!(!locate_out.output.contains("CANARY_SECRET_2"), "{}", locate_out.output);

            let rep_out = crate::tool::replace::ReplaceTool::new()
                .execute(
                    json!({"pattern": "CANARY_", "replacement": "REPLACED_", "path": "."}),
                    ctx,
                )
                .await
                .expect("replace walk");
            assert!(rep_out.output.contains("public.py"), "{}", rep_out.output);
            assert_eq!(
                std::fs::read_to_string(workspace.join(".env")).expect("env"),
                "SECRET_ENV=CANARY_SECRET_1\n"
            );
            assert_eq!(
                std::fs::read_to_string(secrets.join("auth.py")).expect("auth"),
                "TOKEN = 'CANARY_SECRET_2'\n"
            );
            assert_eq!(
                std::fs::read_to_string(workspace.join("public.py")).expect("public"),
                "PUBLIC = 'REPLACED_PUBLIC'\n"
            );
        });
        let _ = temp;
    }

    #[test]
    fn debug_breakpoints_extract_file_paths_for_policy_and_restricted_paths() {
        let input = json!({
            "action": "start",
            "program": "app.py",
            "breakpoints": ["secrets/auth.py:12 if token", "Store::open", "total"],
            "remove": ["secrets/key.py:3"]
        });
        let paths = named_path_texts("debug", &input);
        assert_eq!(paths, vec!["app.py", "secrets/auth.py", "secrets/key.py"]);
    }

    #[test]
    fn dangling_symlinks_tab_patch_headers_and_browser_file_urls_enforce_restricted_paths() {
        let _lock = crate::storage::lock_test_env();
        let cfg_home = tempfile::tempdir().expect("config home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", cfg_home.path());
        std::fs::write(
            cfg_home.path().join("config.toml"),
            "[tools]\nrestricted_paths = [\"**/.env\"]\n",
        )
        .expect("write config");
        crate::config::invalidate_config_cache();
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => crate::env::set_var("HORON_HOME", value),
                    None => crate::env::remove_var("HORON_HOME"),
                }
                crate::config::invalidate_config_cache();
            }
        }
        let _restore = Restore(previous);

        // Unified-diff TAB headers must extract target paths just like space headers.
        let tab_patch = "--- a/ok.txt\n+++ b/ok.txt\n@@ -1 +1 @@\n-a\n+b\n---\ta/.env\t2026-01-01\n+++\tb/.env\t2026-01-01\n@@ -1 +1 @@\n-OLD\n+NEW\n";
        assert_eq!(patch_paths(tab_patch), vec!["ok.txt", ".env"]);
        // Names that git quotes, and files without hunks.
        assert_eq!(
            patch_paths("--- \"a/\\056env\"\n+++ \"b/\\056env\"\ndiff --git a/s/k b/s/k\nnew file mode 100644\n"),
            vec![".env", "s/k"]
        );
        assert_eq!(
            patch_paths("---\t\ta/secrets/k.txt\n+++\t\tb/secrets/k.txt\n"),
            vec!["secrets/k.txt"]
        );

        // Browser file:// URLs with ?query, #fragment, localhost, or uppercase scheme must resolve to the file path.
        assert_eq!(
            named_path_texts("browser", &json!({"action": "open", "url": "file:///tmp/ws/.env?x=1"})),
            vec!["/tmp/ws/.env"]
        );
        assert_eq!(
            named_path_texts("browser", &json!({"action": "open", "url": "file:///tmp/ws/.env#top"})),
            vec!["/tmp/ws/.env"]
        );
        assert_eq!(
            named_path_texts(
                "browser",
                &json!({"action": "open", "url": "file://localhost/tmp/ws/.env?a=1#b"})
            ),
            vec!["/tmp/ws/.env"]
        );
        assert_eq!(
            named_path_texts("browser", &json!({"action": "open", "url": "FILE:///tmp/ws/.env"})),
            vec!["/tmp/ws/.env"]
        );

        let (_temp, workspace) = workspace();
        assert!(
            crate::approval_grants::restricted_match(
                "apply_patch",
                &json!({"patch_text": tab_patch}),
                Some(&workspace),
            )
            .is_some(),
            "TAB-header unified diff targeting .env must trigger restricted_paths"
        );
        let browser_query = format!("file://{}/.env?cache=0", workspace.display());
        assert!(
            crate::approval_grants::restricted_match(
                "browser",
                &json!({"action": "open", "url": browser_query}),
                Some(&workspace),
            )
            .is_some(),
            "browser file:// URL with ?query targeting .env must trigger restricted_paths"
        );
        let ast_path_call = json!({"pattern": "a", "rewrite": "b", "path": ".env"});
        assert!(
            crate::approval_grants::restricted_match("ast_edit", &ast_path_call, Some(&workspace)).is_some(),
            "ast_edit with path alias targeting .env must trigger restricted_paths"
        );
        let ast_paths = named_paths("ast_edit", &ast_path_call, Some(&workspace));
        assert!(matches!(
            crate::approval::evaluate(crate::approval::ApprovalCall {
                tool: "ast_edit",
                effects: crate::tool::ast_tools::AstEditTool::new().effects_for_input(&ast_path_call),
                mode: crate::config::ApprovalMode::Write,
                dual_confirm: &[],
                danger: None,
                bash_pattern: None,
                paths: &ast_paths,
                restricted: None,
            }),
            crate::approval::ApprovalEvaluation::RequiresApproval { .. }
        ));

        // Hosted workspace containment must also reject TAB-header escape diffs.
        let escape_tab = "---\ta/../outside.txt\n+++\tb/../outside.txt\n@@ -1 +1 @@\n-a\n+b\n";
        let err = enforce_with_containment(
            "patch",
            &json!({"patch_text": escape_tab}),
            &context("hosted-tab-escape", &workspace),
            || true,
        )
        .expect_err("TAB-header diff escaping workspace must be blocked");
        assert!(err.to_string().contains("outside the workspace"), "{err}");

        // Dangling symlink pointing to a non-existent restricted target (.env) must match restricted_paths.
        let dangling = workspace.join("dangling_to_env.txt");
        if horon_agent_platform::fs::symlink_file(Path::new(".env"), &dangling).is_ok() {
            assert!(
                crate::approval_grants::restricted_match(
                    "write",
                    &json!({"file_path": "dangling_to_env.txt", "content": "X=1"}),
                    Some(&workspace),
                )
                .is_some(),
                "dangling symlink to .env must trigger restricted_paths"
            );
            assert!(
                crate::approval_grants::restricted_match(
                    "apply_patch",
                    &json!({"patch_text": "*** Begin Patch\n*** Add File: dangling_to_env.txt\n+X=1\n*** End Patch"}),
                    Some(&workspace),
                )
                .is_some(),
                "apply_patch through dangling symlink to .env must trigger restricted_paths"
            );
        }
    }

    #[test]
    fn resolve_path_strips_redundant_curdir_segments_without_collapsing_parents() {
        let base = Path::new("/work");
        let ctx = ToolContext {
            session_id: "resolve-path-test".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: Some(base.to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        };
        for (input, expected) in [
            ("./a.txt", "/work/a.txt"),
            ("././a.txt", "/work/a.txt"),
            (".", "/work"),
            ("./sub/./a.txt", "/work/sub/a.txt"),
            ("sub/./a.txt", "/work/sub/a.txt"),
            ("sub/.", "/work/sub"),
            ("/work/./a.txt", "/work/a.txt"),
            ("link/../a.txt", "/work/link/../a.txt"),
            ("../a.txt", "/work/../a.txt"),
        ] {
            assert_eq!(ctx.resolve_path(Path::new(input)), PathBuf::from(expected), "{input}");
            assert_eq!(resolve_against(input, Some(base)), PathBuf::from(expected), "{input}");
        }
        assert_eq!(resolve_against(".", None), PathBuf::from("."));
        assert_eq!(resolve_against("", None), PathBuf::from(""));
    }
}
