//! `stat`-validated cache over resolved rule sources.
//!
//! Every rule directory, every `.md`/`.mdc` file inside it, and every sticky
//! `RULES.md` file is stamped with [`FileStamp`] (`None` when absent). When all
//! stamps match, the cached candidate list is returned with zero `read_dir` and
//! zero `File::open` calls. When anything changed, unchanged rule files reuse
//! their parsed metadata and lazy body cache from the previous build.

use super::ParsedRule;
use super::sources::{self, EntryKind, SourcePath};
use crate::skill::FileStamp;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

const MAX_SLOTS: usize = 64;

type ReuseKey = (PathBuf, &'static str, EntryKind);
type Reused = HashMap<ReuseKey, (FileStamp, Option<ParsedRule>)>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    workspace: PathBuf,
    agent_home: Option<PathBuf>,
    omp_user: bool,
    dirs_only: bool,
    restricted_paths: Vec<String>,
}

struct FilePrint {
    path: PathBuf,
    stamp: Option<FileStamp>,
}

enum SourcePrintKind {
    Dir {
        dir_stamp: Option<FileStamp>,
        files: Vec<FilePrint>,
    },
    Sticky {
        file_stamp: Option<FileStamp>,
    },
}

struct SourcePrint {
    source: SourcePath,
    print: SourcePrintKind,
}

struct CachedOverlay {
    sources: Vec<SourcePrint>,
    candidates: Arc<[ParsedRule]>,
    reused: Reused,
}

struct Slot {
    overlay: Arc<CachedOverlay>,
    last_used: u64,
}

static SLOTS: LazyLock<Mutex<HashMap<CacheKey, Slot>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn slots() -> MutexGuard<'static, HashMap<CacheKey, Slot>> {
    SLOTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn tick() -> u64 {
    static TICK: AtomicU64 = AtomicU64::new(0);
    TICK.fetch_add(1, Ordering::Relaxed)
}

fn stamp_if_dir(path: &Path) -> Option<FileStamp> {
    match FileStamp::capture_if_dir(path) {
        Ok(stamp) => stamp,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            crate::logging::debug(&format!("Rules: cannot stat {}: {error}", path.display()));
            None
        }
    }
}

fn stamp_if_file(path: &Path) -> Option<FileStamp> {
    match FileStamp::capture_if_file(path) {
        Ok(stamp) => stamp,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            crate::logging::debug(&format!("Rules: cannot stat {}: {error}", path.display()));
            None
        }
    }
}

fn key_for(working_dir: Option<&Path>, omp_user: bool, dirs_only: bool) -> Option<CacheKey> {
    // Key on the caller-supplied paths directly instead of calling
    // `canonicalize` on every tool call; every cache hit still validates each
    // resolved source against live filesystem stamps.
    let workspace = match working_dir {
        Some(dir) => dir.to_path_buf(),
        None => match std::env::current_dir() {
            Ok(dir) => dir,
            Err(_) => return None,
        },
    };
    let agent_home = match crate::storage::horon_agent_dir() {
        Ok(home) => Some(home),
        Err(error) => {
            crate::logging::debug(&format!("Rules: agent home unavailable for cache key: {error}"));
            None
        }
    };
    let restricted_paths = crate::config::config().tools.restricted_paths.clone();
    Some(CacheKey {
        workspace,
        agent_home,
        omp_user,
        dirs_only,
        restricted_paths,
    })
}

/// Parsed rule candidates for `(working_dir, omp_user)` in precedence order.
pub(super) fn candidates(working_dir: Option<&Path>, omp_user: bool) -> Arc<[ParsedRule]> {
    candidates_inner(working_dir, omp_user, false)
}

/// Parsed rule candidates from rule directories only (omitting sticky
/// `RULES.md` files, which never carry path globs).
pub(super) fn dir_candidates(working_dir: Option<&Path>, omp_user: bool) -> Arc<[ParsedRule]> {
    candidates_inner(working_dir, omp_user, true)
}

fn candidates_inner(working_dir: Option<&Path>, omp_user: bool, dirs_only: bool) -> Arc<[ParsedRule]> {
    let resolved = if dirs_only {
        sources::resolve_dirs_only(working_dir, omp_user)
    } else {
        sources::resolve(working_dir, omp_user)
    };
    let Some(key) = key_for(working_dir, omp_user, dirs_only) else {
        return Arc::clone(&build(working_dir, resolved, &Reused::new()).candidates);
    };

    let cached = slots().get_mut(&key).map(|slot| {
        slot.last_used = tick();
        Arc::clone(&slot.overlay)
    });
    if let Some(cached) = &cached
        && is_current(cached, &resolved)
    {
        return Arc::clone(&cached.candidates);
    }

    let empty = Reused::new();
    let reuse = cached.as_ref().map_or(&empty, |cached| &cached.reused);
    let rebuilt = Arc::new(build(working_dir, resolved, reuse));
    let list = Arc::clone(&rebuilt.candidates);
    insert(key, rebuilt);
    list
}

fn is_current(cached: &CachedOverlay, resolved: &[SourcePath]) -> bool {
    cached.sources.len() == resolved.len()
        && cached
            .sources
            .iter()
            .zip(resolved.iter())
            .all(|(entry, expected)| entry.source == *expected && print_is_current(&entry.source, &entry.print))
}

fn print_is_current(source: &SourcePath, print: &SourcePrintKind) -> bool {
    match print {
        SourcePrintKind::Dir { dir_stamp, files } => {
            stamp_if_dir(&source.path) == *dir_stamp && files.iter().all(|file| stamp_if_file(&file.path) == file.stamp)
        }
        SourcePrintKind::Sticky { file_stamp } => stamp_if_file(&source.path) == *file_stamp,
    }
}

/// Capture stamps before reading file contents so any concurrent edit leaves a
/// newer stamp on disk and forces a rebuild on the next check.
fn build(working_dir: Option<&Path>, resolved: Vec<SourcePath>, reuse: &Reused) -> CachedOverlay {
    let sources: Vec<SourcePrint> = resolved.into_iter().map(capture_source).collect();
    let mut parsed_list = Vec::new();
    let mut next_reuse = Reused::new();

    for entry in &sources {
        match &entry.print {
            SourcePrintKind::Dir { files, .. } => {
                for file in files {
                    let Some(file_stamp) = &file.stamp else {
                        continue;
                    };
                    load_or_reuse(
                        &file.path,
                        working_dir,
                        entry.source.id,
                        entry.source.kind,
                        file_stamp,
                        reuse,
                        &mut parsed_list,
                        &mut next_reuse,
                    );
                }
            }
            SourcePrintKind::Sticky { file_stamp } => {
                let Some(file_stamp) = file_stamp else {
                    continue;
                };
                load_or_reuse(
                    &entry.source.path,
                    working_dir,
                    entry.source.id,
                    entry.source.kind,
                    file_stamp,
                    reuse,
                    &mut parsed_list,
                    &mut next_reuse,
                );
            }
        }
    }

    CachedOverlay {
        sources,
        candidates: parsed_list.into(),
        reused: next_reuse,
    }
}

#[allow(clippy::too_many_arguments)]
fn load_or_reuse(
    path: &Path,
    working_dir: Option<&Path>,
    source_id: &'static str,
    kind: EntryKind,
    file_stamp: &FileStamp,
    reuse: &Reused,
    parsed_list: &mut Vec<ParsedRule>,
    next_reuse: &mut Reused,
) {
    let rkey = (path.to_path_buf(), source_id, kind);
    if let Some((prev_stamp, prev_parsed)) = reuse.get(&rkey)
        && prev_stamp == file_stamp
    {
        if let Some(rule) = prev_parsed {
            parsed_list.push(rule.clone());
        }
        next_reuse.insert(rkey, (file_stamp.clone(), prev_parsed.clone()));
        return;
    }

    match super::parse_candidate(path, working_dir, source_id, kind) {
        Ok(Some(parsed)) => {
            parsed_list.push(parsed.clone());
            next_reuse.insert(rkey, (file_stamp.clone(), Some(parsed)));
        }
        Ok(None) => {
            next_reuse.insert(rkey, (file_stamp.clone(), None));
        }
        Err(error) => {
            crate::logging::debug(&format!("Rules: failed to read {}: {error}", path.display()));
        }
    }
}

fn capture_source(source: SourcePath) -> SourcePrint {
    let print = match source.kind {
        EntryKind::Dir => {
            let dir_stamp = stamp_if_dir(&source.path);
            let mut files = Vec::new();
            if dir_stamp.is_some() {
                match std::fs::read_dir(&source.path) {
                    Ok(entries) => {
                        for entry in entries.flatten() {
                            let path = entry.path();
                            if sources::has_rule_extension(&path) {
                                let file_stamp = stamp_if_file(&path);
                                files.push(FilePrint {
                                    path,
                                    stamp: file_stamp,
                                });
                            }
                        }
                    }
                    Err(error) => {
                        crate::logging::debug(&format!("Rules: cannot list {}: {error}", source.path.display()));
                    }
                }
                files.sort_by(|a, b| a.path.cmp(&b.path));
            }
            SourcePrintKind::Dir { dir_stamp, files }
        }
        EntryKind::Sticky(_) => SourcePrintKind::Sticky {
            file_stamp: stamp_if_file(&source.path),
        },
    };
    SourcePrint { source, print }
}

fn insert(key: CacheKey, overlay: Arc<CachedOverlay>) {
    let mut slots = slots();
    slots.insert(
        key,
        Slot {
            overlay,
            last_used: tick(),
        },
    );
    while slots.len() > MAX_SLOTS {
        let Some(oldest) = slots
            .iter()
            .min_by_key(|(_, slot)| slot.last_used)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        slots.remove(&oldest);
    }
}
