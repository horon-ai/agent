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
//! applies only to a hosted process (see `workspace_containment_applies`).
//! A process serving its own operator lets `write`, `edit`, `apply_patch` and
//! `replace` reach any path the OS account can, as `bash` always could.

use super::ToolContext;
use serde_json::Value;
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

#[cfg(test)]
pub(crate) fn clear_session_path_policy(session_id: &str) {
    let mut policies = SESSION_PATH_POLICIES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    policies.remove(session_id);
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
/// whether it asks first. A hosting policy that failed to resolve keeps the
/// boundary.
fn workspace_containment_applies() -> bool {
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
    let check_boundary = is_mutating_file_tool(tool) && ctx.working_dir.is_some() && containment_applies();
    if deny.is_none() && !check_boundary {
        return Ok(());
    }
    let paths = resolved_paths(tool, input, ctx);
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
#[allow(dead_code)] // Consumed by Wave 2 callers (read_skill, ast_tools, read_sqlite, read_archive).
pub(crate) fn enforce_path(tool: &str, path: &Path, ctx: &ToolContext) -> anyhow::Result<()> {
    if path.to_str().is_some_and(is_local_uri) {
        return Ok(());
    }
    let deny = session_path_policy(&ctx.session_id);
    let check_boundary = is_mutating_file_tool(tool) && ctx.working_dir.is_some() && workspace_containment_applies();
    if deny.is_none() && !check_boundary {
        return Ok(());
    }
    let resolved = ctx.resolve_path(path);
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

fn is_mutating_file_tool(tool: &str) -> bool {
    matches!(
        tool,
        "write" | "edit" | "apply_patch" | "replace" | "hashline_edit" | "patch"
    )
}

fn canonical_or_normalized(path: &Path) -> PathBuf {
    resolve_target_realpath(path).unwrap_or_else(|_| path.to_path_buf())
}

fn resolve_target_realpath(path: &Path) -> std::io::Result<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(path) {
        return Ok(real);
    }

    use std::collections::VecDeque;
    use std::path::Component;

    let mut queue: VecDeque<std::ffi::OsString> = VecDeque::new();
    let mut resolved = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir()?
    };
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => queue.push_back(std::ffi::OsString::from("..")),
            Component::Normal(part) => queue.push_back(part.to_os_string()),
        }
    }
    let mut symlinks = 0usize;
    while let Some(part) = queue.pop_front() {
        if part == "." || part.is_empty() {
            continue;
        }
        if part == ".." {
            resolved.pop();
            continue;
        }
        resolved.push(&part);
        match std::fs::symlink_metadata(&resolved) {
            Ok(meta) if horon_agent_platform::fs::is_path_link(&meta) => {
                symlinks += 1;
                if symlinks > 40 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "too many levels of symbolic links",
                    ));
                }
                let target = std::fs::read_link(&resolved)?;
                if target.is_absolute() {
                    resolved = PathBuf::new();
                } else {
                    resolved.pop();
                }
                let mut next = VecDeque::new();
                for c in target.components() {
                    match c {
                        Component::Prefix(p) => resolved.push(p.as_os_str()),
                        Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
                        Component::CurDir => {}
                        Component::ParentDir => next.push_back(std::ffi::OsString::from("..")),
                        Component::Normal(seg) => next.push_back(seg.to_os_string()),
                    }
                }
                while let Some(seg) = queue.pop_front() {
                    next.push_back(seg);
                }
                queue = next;
            }
            Ok(_) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(err) => return Err(err),
        }
    }
    let mut existing = resolved.as_path();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(mut canon) => {
                for part in suffix.into_iter().rev() {
                    canon.push(part);
                }
                return Ok(canon);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                let Some(parent) = existing.parent() else {
                    return Ok(resolved);
                };
                if let Some(name) = existing.file_name() {
                    suffix.push(name.to_os_string());
                }
                existing = parent;
            }
            Err(err) => return Err(err),
        }
    }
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

/// The text a call gives for each path it names, before any resolution.
///
/// The approval gate matches `[tools] restricted_paths` against this text as
/// well as the resolved path: a glob can name what the user typed, and a path
/// that does not resolve (a file that does not exist yet) still has to be
/// matchable.
pub(crate) fn named_path_texts<'a>(tool: &str, input: &'a Value) -> Vec<&'a str> {
    let keys: &[&str] = match tool {
        "read" | "write" => &["file_path"],
        "edit" | "hashline_edit" => &["file_path", "move_to"],
        "replace" => &["path", "file_path"],
        "ls" => &["path"],
        "agentgrep" => &["path", "file", "file_path"],
        "lsp" => &["file"],
        "apply_patch" => &["file_path", "path"],
        _ => &[],
    };
    let Some(object) = input.as_object() else {
        return Vec::new();
    };

    let mut named: Vec<&str> = Vec::new();
    for key in keys {
        if let Some(path) = object.get(*key).and_then(Value::as_str) {
            // A URI-shaped reference names content its reader resolves
            // (`agent://`, `artifact://`, `history://`, `horon://`, `memory://`, `rule://`, `skill://`), not a file
            // in the working directory; a deny rule on the literal text would
            // reject the whole read. The `skill://` reader checks the real file.
            if is_local_uri(path) {
                continue;
            }
            named.push(path);
        }
    }
    if matches!(tool, "apply_patch" | "patch")
        && let Some(patch) = object.get("patch_text").and_then(Value::as_str)
    {
        named.extend(patch_paths(patch));
    }

    named.retain(|path| !is_local_uri(path));
    named
}

/// The paths `tool` names, resolved against `working_dir`.
///
/// Shared with the approval gate so a grant is written for exactly the path the
/// call will touch instead of a second, drifting key table.
pub(crate) fn named_paths(tool: &str, input: &Value, working_dir: Option<&Path>) -> Vec<PathBuf> {
    let named = named_path_texts(tool, input);
    if named.is_empty() {
        return Vec::new();
    }
    named
        .into_iter()
        .map(|path| match path {
            path if Path::new(path).is_absolute() => PathBuf::from(path),
            path => match working_dir {
                Some(base) => base.join(path),
                None => PathBuf::from(path),
            },
        })
        .collect()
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
                let resolved = resolve(path);
                if seen.insert(resolved.clone()) {
                    touched.push(("patch", resolved));
                }
            }
        } else {
            for path in patch_entries {
                let resolved = resolve(path);
                if !touched.iter().any(|(_, existing)| *existing == resolved) {
                    touched.push(("patch", resolved));
                }
            }
        }
    }
    touched
}

/// File paths named in patch headers. Deletions are included because the
/// path was still touched; `/dev/null` sides of unified diffs are not.
pub(crate) fn patch_paths(patch: &str) -> Vec<&str> {
    let mut paths = Vec::new();
    for line in patch.lines() {
        let path = [
            "*** Add File: ",
            "*** Update File: ",
            "*** Delete File: ",
            "*** Move to: ",
        ]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .or_else(|| {
            let header = line.strip_prefix("+++ ").or_else(|| line.strip_prefix("--- "))?;
            let header = header.split('\t').next().unwrap_or(header).trim();
            if header == "/dev/null" {
                return None;
            }
            Some(
                header
                    .strip_prefix("a/")
                    .or_else(|| header.strip_prefix("b/"))
                    .unwrap_or(header),
            )
        });
        if let Some(path) = path.map(str::trim).filter(|path| !path.is_empty())
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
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
        "memory://",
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
    use crate::tool::agentgrep::AgentGrepTool;
    use crate::tool::{
        Tool, ToolExecutionMode, apply_patch::ApplyPatchTool, edit::EditTool, ls::LsTool, read::ReadTool,
        replace::ReplaceTool, write::WriteTool,
    };
    use serde_json::json;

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
    async fn path_policy_denies_read() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-read";
        let target = workspace.join("kept.txt");
        std::fs::write(&target, "content").expect("seed file");
        let _guard = register_session_path_policy(session, deny_under(&workspace));

        let error = ReadTool::new()
            .execute(json!({"file_path": target}), context(session, temp.path()))
            .await
            .expect_err("a denied read must not run");

        assert_blocked(&error);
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
    async fn path_policy_denies_replace() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-replace";
        let target = workspace.join("kept.txt");
        std::fs::write(&target, "before").expect("seed file");
        let _guard = register_session_path_policy(session, deny_under(&workspace));

        let error = ReplaceTool::new()
            .execute(
                json!({"pattern": "before", "replacement": "after", "path": workspace}),
                context(session, temp.path()),
            )
            .await
            .expect_err("a denied replace must not run");

        assert_blocked(&error);
        assert_eq!(
            std::fs::read_to_string(&target).expect("read back"),
            "before",
            "a denied replace must leave the file untouched"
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

    #[tokio::test]
    async fn path_policy_denies_ls() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-ls";
        let _guard = register_session_path_policy(session, deny_under(&workspace));

        let error = LsTool::new()
            .execute(json!({"path": workspace}), context(session, temp.path()))
            .await
            .expect_err("a denied listing must not run");

        assert_blocked(&error);
    }

    #[tokio::test]
    async fn path_policy_denies_agentgrep() {
        let (temp, workspace) = workspace();
        let session = "path-policy-denies-agentgrep";
        std::fs::write(workspace.join("kept.txt"), "needle").expect("seed file");
        let _guard = register_session_path_policy(session, deny_under(&workspace));

        let error = AgentGrepTool::new()
            .execute(
                json!({"query": "needle", "path": workspace}),
                context(session, temp.path()),
            )
            .await
            .expect_err("a denied search must not run");

        assert_blocked(&error);
    }

    #[tokio::test]
    async fn path_policy_empty_allows() {
        let (temp, workspace) = workspace();
        let session = "path-policy-empty";
        clear_session_path_policy(session);
        let target = workspace.join("allowed.txt");

        let output = WriteTool::new()
            .execute(
                json!({"file_path": target, "content": "content"}),
                context(session, temp.path()),
            )
            .await
            .expect("an unregistered session keeps the old behavior");

        assert!(output.output.contains("allowed.txt"));
        assert!(target.exists(), "an unregistered session still writes");
    }

    #[tokio::test]
    async fn normal_mode_writes_outside_the_workspace() {
        let (temp, workspace) = workspace();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).expect("create outside dir");
        let outside_file = outside.join("notes.txt");
        std::fs::write(&outside_file, "ORIG").expect("seed outside file");

        let absolute = outside.join("absolute.txt");
        WriteTool::new()
            .execute(
                json!({"file_path": absolute, "content": "ABS"}),
                context("normal-outside-absolute", &workspace),
            )
            .await
            .expect("an absolute path outside the workspace is writable");
        assert_eq!(std::fs::read_to_string(&absolute).unwrap(), "ABS");

        WriteTool::new()
            .execute(
                json!({"file_path": "../outside/relative.txt", "content": "REL"}),
                context("normal-outside-dotdot", &workspace),
            )
            .await
            .expect("a ../ path outside the workspace is writable");
        assert_eq!(std::fs::read_to_string(outside.join("relative.txt")).unwrap(), "REL");

        ApplyPatchTool::new()
            .execute(
                json!({"patch_text": "*** Begin Patch\n*** Add File: ../outside/patched.txt\n+PATCHED\n*** End Patch"}),
                context("normal-outside-patch", &workspace),
            )
            .await
            .expect("apply_patch outside the workspace runs");
        assert_eq!(
            std::fs::read_to_string(outside.join("patched.txt")).unwrap(),
            "PATCHED\n"
        );

        EditTool::new()
            .execute(
                json!({"file_path": outside_file, "old_string": "ORIG", "new_string": "EDITED"}),
                context("normal-outside-edit", &workspace),
            )
            .await
            .expect("edit outside the workspace runs");
        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "EDITED");

        let link = workspace.join("outside_link.txt");
        if horon_agent_platform::fs::symlink_file(&outside_file, &link).is_ok() {
            WriteTool::new()
                .execute(
                    json!({"file_path": "outside_link.txt", "content": "LINKED"}),
                    context("normal-outside-symlink", &workspace),
                )
                .await
                .expect("a symlink to a file outside the workspace is writable");
            assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "LINKED");
        }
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

    #[test]
    fn path_policy_allows_rule_uri_while_denying_outside_paths() {
        let (temp, workspace) = workspace();
        let allowed = workspace.join("src");
        std::fs::create_dir_all(&allowed).expect("create allowed dir");
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "secret").expect("seed outside file");

        let allowed_root = canonical_or_normalized(&allowed);
        let session = "path-policy-rule-uri";
        let _guard = register_session_path_policy(
            session,
            Arc::new(move |path: &Path| {
                let real = canonical_or_normalized(path);
                (!real.starts_with(allowed_root.as_path()))
                    .then(|| format!("{} is outside the allowed workspace", path.display()))
            }),
        );
        let ctx = context(session, &workspace);

        enforce("read", &json!({ "file_path": "rule://sample" }), &ctx)
            .expect("rule://sample must bypass filesystem path denial");
        enforce("read", &json!({ "file_path": "RULE://sample" }), &ctx)
            .expect("RULE://sample must bypass filesystem path denial case-insensitively");
        enforce("read", &json!({ "file_path": "src/lib.rs" }), &ctx).expect("inside-allowed path must succeed");

        let dotdot_err = enforce("read", &json!({ "file_path": "../outside.txt" }), &ctx)
            .expect_err("../outside.txt must be denied by path policy");
        assert_blocked(&dotdot_err);

        let abs_err = enforce("read", &json!({ "file_path": outside }), &ctx)
            .expect_err("outside absolute path must be denied by path policy");
        assert_blocked(&abs_err);
    }

    #[test]
    fn read_effects_treat_rule_uri_as_local_and_https_as_remote() {
        let tool = ReadTool::new();

        for local in ["rule://sample", "RULE://sample"] {
            let effects = tool.effects_for_input(&json!({ "file_path": local }));
            assert_eq!(effects, crate::tool::ToolEffects::read(), "{local} must stay local");
            assert!(!effects.networks(), "{local} must not claim network effects");
        }

        let remote = tool.effects_for_input(&json!({ "file_path": "https://example.com/x" }));
        assert_eq!(
            remote,
            crate::tool::ToolEffects::read().union(crate::tool::ToolEffects::network())
        );
        assert!(remote.networks(), "https:// URLs must claim network effects");
    }
}
