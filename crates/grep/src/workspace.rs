//! The files of a workspace: which ones a search covers, and how they are
//! shared out over threads.

use crate::names;
use anyhow::{Result, anyhow};
use ignore::overrides::{Override, OverrideBuilder};
use ignore::types::{Types, TypesBuilder};
use ignore::{DirEntry, WalkBuilder, WalkState};
use std::collections::HashSet;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;

/// Files one thread takes at a time.
const BATCH: usize = 16;
/// Entries one thread walks before the walk itself is shared out. Sharing it
/// costs a few milliseconds at the end, when threads without work sleep.
const ALONE_ENTRIES: usize = 4000;
const MAX_THREADS: usize = 12;

#[derive(Clone, Copy)]
pub struct SearchScope<'a> {
    pub root: &'a Path,
    /// The one file to search, which no ignore file or glob leaves out.
    pub file: Option<&'a Path>,
    pub file_type: Option<&'a str>,
    pub glob: Option<&'a str>,
    pub hidden: bool,
    pub no_ignore: bool,
    /// Optional per-file predicate checked before a walked file is opened.
    pub allow_path: Option<&'a (dyn Fn(&Path) -> bool + Sync)>,
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    /// Lossy relative path used for matching, scoring, and role inference.
    pub relative_path: String,
    /// Raw bytes of the relative path when it is not valid UTF-8 (Unix only).
    /// `None` for ordinary UTF-8 paths.
    pub relative_raw: Option<Vec<u8>>,
}

impl FileEntry {
    /// Display path that is unique per file: the lossy relative path, plus a
    /// stable suffix derived from the native bytes when the name is not
    /// valid UTF-8 (see [`disambiguate_display_path`]).
    pub fn display_path(&self) -> String {
        disambiguate_display_path(&self.relative_path, self.relative_raw.as_deref())
    }

    /// Full hex encoding of the raw relative path bytes for JSON consumers,
    /// present only when the path is not valid UTF-8.
    pub fn path_bytes_hex(&self) -> Option<String> {
        self.relative_raw.as_deref().map(path_bytes_hex)
    }
}

#[derive(Debug, Clone)]
pub struct TextFile {
    pub path: PathBuf,
    /// Lossy relative path used for matching, scoring, and role inference.
    pub relative_path: String,
    /// Raw bytes of the relative path when it is not valid UTF-8 (Unix only).
    pub relative_raw: Option<Vec<u8>>,
    pub text: String,
}

impl TextFile {
    /// See [`FileEntry::display_path`].
    pub fn display_path(&self) -> String {
        disambiguate_display_path(&self.relative_path, self.relative_raw.as_deref())
    }

    /// See [`FileEntry::path_bytes_hex`].
    pub fn path_bytes_hex(&self) -> Option<String> {
        self.relative_raw.as_deref().map(path_bytes_hex)
    }
}

/// Run `work` on every file `scope` covers and return what it finds, in the
/// order of the paths.
///
/// One thread walks a small tree while others already work on its files. A
/// larger tree is walked by all of them.
pub fn map_files<T: Send>(scope: &SearchScope<'_>, work: impl Fn(&FileEntry) -> Option<T> + Sync) -> Result<Vec<T>> {
    Ok(Walk::new(scope)?.map(work))
}

/// Every file of the workspace at `root`, in the order of the paths.
pub fn every_file(root: &Path, hidden: bool) -> Vec<FileEntry> {
    let scope = SearchScope {
        root,
        file: None,
        file_type: None,
        glob: None,
        hidden,
        no_ignore: false,
        allow_path: None,
    };
    let walk = Walk {
        scope: &scope,
        file_type: None,
        glob: None,
    };
    walk.map(|file| Some(file.clone()))
}

/// Walk on this thread and work on others. Returns the files done so far when
/// the tree turns out to be too large for that.
fn walk_alone<T: Send>(
    walk: &Walk<'_>,
    threads: usize,
    work: &(impl Fn(&FileEntry) -> Option<T> + Sync),
    found: &Mutex<Vec<(PathBuf, T)>>,
) -> Option<HashSet<PathBuf>> {
    let (batches, queue) = mpsc::channel::<Vec<FileEntry>>();
    let queue = Mutex::new(queue);
    let run = || {
        let mut own = Vec::new();
        loop {
            // One thread waits for the next batch, the others for the lock.
            let next = lock(&queue).recv();
            let Ok(batch) = next else { break };
            own.extend(
                batch
                    .into_iter()
                    .filter_map(|file| work(&file).map(|result| (file.path, result))),
            );
        }
        lock(found).append(&mut own);
    };
    let mut seen = HashSet::new();
    let mut large = false;
    thread::scope(|others| {
        let mut running = 1;
        let mut batch = Vec::with_capacity(BATCH);
        for (visited, entry) in walk.builder().build().enumerate() {
            if threads > 1 && visited == ALONE_ENTRIES {
                large = true;
                break;
            }
            let Some(file) = walk.file(entry) else { continue };
            seen.insert(file.path.clone());
            batch.push(file);
            if batch.len() == BATCH {
                if running < threads {
                    others.spawn(run);
                    running += 1;
                }
                if batches.send(std::mem::take(&mut batch)).is_err() {
                    break;
                }
            }
        }
        if batches.send(batch).is_ok() {
            drop(batches);
            run();
        }
    });
    large.then_some(seen)
}

/// Walk on every thread, which also does the work on the files it meets.
fn walk_together<T: Send>(
    walk: &Walk<'_>,
    threads: usize,
    seen: &HashSet<PathBuf>,
    work: &(impl Fn(&FileEntry) -> Option<T> + Sync),
    found: &Mutex<Vec<(PathBuf, T)>>,
) {
    walk.builder().threads(threads).build_parallel().run(|| {
        Box::new(move |entry| {
            if let Some(file) = walk.file(entry)
                && !seen.contains(&file.path)
                && let Some(result) = work(&file)
            {
                lock(found).push((file.path, result));
            }
            WalkState::Continue
        })
    });
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A walk over the tree of a scope, and the filters on its files.
struct Walk<'a> {
    scope: &'a SearchScope<'a>,
    file_type: Option<Types>,
    glob: Option<Override>,
}

impl<'a> Walk<'a> {
    fn new(scope: &'a SearchScope<'a>) -> Result<Self> {
        Ok(Self {
            scope,
            file_type: scope.file_type.map(build_file_type).transpose()?,
            glob: scope.glob.map(|glob| build_glob(scope.root, glob)).transpose()?,
        })
    }

    fn map<T: Send>(&self, work: impl Fn(&FileEntry) -> Option<T> + Sync) -> Vec<T> {
        let threads = thread::available_parallelism()
            .map_or(1, NonZeroUsize::get)
            .min(MAX_THREADS);
        let found = Mutex::new(Vec::new());
        if let Some(seen) = walk_alone(self, threads, &work, &found) {
            walk_together(self, threads, &seen, &work, &found);
        }
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        // By the bytes of the path, so that names whose display is the same keep
        // one order on every filesystem.
        found.sort_by(|(one, _): &(PathBuf, T), (other, _)| one.as_os_str().cmp(other.as_os_str()));
        found.into_iter().map(|(_, result)| result).collect()
    }

    fn builder(&self) -> WalkBuilder {
        let mut builder = WalkBuilder::new(self.scope.file.unwrap_or(self.scope.root));
        builder.hidden(!self.scope.hidden);
        // Linked files and directories are searched too. The walk notices loops
        // and skips broken links; what a link reaches outside the root counts.
        builder.follow_links(true);
        if let Some(glob) = &self.glob {
            // Part of the walk, as in ripgrep: it leaves out a directory with all
            // that is in it, and what it asks for counts even when ignored.
            builder.overrides(glob.clone());
        }
        if self.scope.no_ignore {
            builder.git_ignore(false);
            builder.git_global(false);
            builder.git_exclude(false);
            builder.ignore(false);
        } else {
            // ripgrep's own ignore file, which the walker does not know.
            builder.add_custom_ignore_filename(".rgignore");
        }
        builder
    }

    /// The file this entry of the walk is, when the scope covers it.
    fn file(&self, entry: Result<DirEntry, ignore::Error>) -> Option<FileEntry> {
        let Ok(entry) = entry else { return None };
        // The directory listing already says what an entry is. Asking for the
        // file itself would open each one on Windows.
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            return None;
        }
        let path = entry.into_path();
        if let Some(file_type) = &self.file_type
            && file_type.matched(&path, false).is_ignore()
        {
            return None;
        }
        if let Some(allow) = self.scope.allow_path
            && !allow(&path)
        {
            return None;
        }
        Some(FileEntry {
            relative_path: normalize_display_path(self.scope.root, &path),
            relative_raw: relative_raw_bytes(self.scope.root, &path),
            path,
        })
    }
}

/// The text of a file, or `None` when it is binary or cannot be read.
///
/// A byte order mark is not part of the text, and one of UTF-16 says how to read
/// a file that would look binary otherwise.
pub fn read_text_file(path: &Path) -> Option<String> {
    let Ok(mut bytes) = fs::read(path) else {
        return None;
    };
    match bytes.as_slice() {
        [0xFF, 0xFE, text @ ..] => return Some(decode_utf16(text, u16::from_le_bytes)),
        [0xFE, 0xFF, text @ ..] => return Some(decode_utf16(text, u16::from_be_bytes)),
        [0xEF, 0xBB, 0xBF, ..] => drop(bytes.drain(..3)),
        _ => {}
    }
    if memchr::memchr(0, &bytes).is_some() {
        return None;
    }
    Some(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair));
    char::decode_utf16(units)
        .map(|found| found.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// The filter ripgrep builds for `-g`, with the rules of ignore files: a bare
/// name matches at any depth, `*` stops at `/`, a leading `/` means the root and
/// `!` leaves out. It matches the bytes of a path.
///
/// Unescaped top-level commas separate several globs, and a leading `./` or
/// `root/` prefix is stripped: ignore files know neither, so such a glob would
/// match nothing.
fn build_glob(root: &Path, glob: &str) -> Result<Override> {
    let mut builder = OverrideBuilder::new(root);
    let root_norm = root
        .to_str()
        .map(|s| normalize_glob_separators(s).trim_end_matches('/').to_string());
    let parts = split_top_level_commas(glob);
    for raw in parts {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(normalized) = normalize_below_root(root_norm.as_deref(), trimmed) else {
            continue;
        };
        for spelling in names::spellings(&normalized) {
            builder
                .add(&spelling)
                .map_err(|error| anyhow!("invalid glob: {error}"))?;
        }
    }
    builder.build().map_err(|error| anyhow!("invalid glob: {error}"))
}

fn normalize_glob_separators(text: &str) -> std::borrow::Cow<'_, str> {
    if std::path::MAIN_SEPARATOR == '\\' && text.contains('\\') {
        std::borrow::Cow::Owned(text.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// Split comma-separated globs only at top level (outside `{...}`, `[...]`,
/// and escaped `\,`). Returns `[glob]` unchanged when no top-level comma exists.
fn split_top_level_commas(glob: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut brace_depth = 0usize;
    let mut in_bracket = false;
    let mut escaped = false;
    for (idx, ch) in glob.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && std::path::MAIN_SEPARATOR != '\\' {
            escaped = true;
            continue;
        }
        match ch {
            '[' if !in_bracket => in_bracket = true,
            ']' if in_bracket => in_bracket = false,
            '{' if !in_bracket => brace_depth += 1,
            '}' if !in_bracket => brace_depth = brace_depth.saturating_sub(1),
            ',' if !in_bracket && brace_depth == 0 => {
                parts.push(&glob[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&glob[start..]);
    parts
}

/// Strip leading `./` or `root/` prefixes from one glob pattern. Returns `None`
/// when a positive glob resolves to the root itself (matches everything).
fn normalize_below_root(root_norm: Option<&str>, glob: &str) -> Option<String> {
    let (not, body) = glob.strip_prefix('!').map_or(("", glob), |rest| ("!", rest));
    let work = normalize_glob_separators(body);
    let mut rest: Option<&str> = None;
    let mut stripped = work.as_ref();
    while let Some(after) = stripped.strip_prefix("./") {
        stripped = after;
        rest = Some(stripped);
    }
    if rest.is_none()
        && let Some(root_prefix) = root_norm.filter(|prefix| !prefix.is_empty())
        && let Some(after) = stripped.strip_prefix(root_prefix)
        && (after.is_empty() || after.starts_with('/'))
    {
        rest = Some(after.trim_start_matches('/'));
    }
    match rest {
        Some("") if not.is_empty() => None,
        Some("") => Some("!/**".to_string()),
        Some(tail) => Some(format!("{not}/{tail}")),
        None => Some(format!("{not}{work}")),
    }
}

/// The files a type stands for: the name of a ripgrep type, such as `python` or
/// `make`, or else an extension, such as `tsx`. Commas separate several.
fn build_file_type(names: &str) -> Result<Types> {
    let mut builder = TypesBuilder::new();
    builder.add_defaults();
    let known: HashSet<String> = builder
        .definitions()
        .iter()
        .map(|definition| definition.name().to_string())
        .collect();
    for (index, name) in names.split(',').map(str::trim).enumerate() {
        let name = name.trim_start_matches("*.").trim_start_matches('.');
        if name.is_empty() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if known.contains(&lower) {
            builder.select(&lower);
            continue;
        }
        let own = format!("extension{index}");
        builder
            .add(&own, &format!("*.{name}"))
            .map_err(|error| anyhow!("invalid type: {error}"))?;
        builder.select(&own);
    }
    builder.build().map_err(|error| anyhow!("invalid type: {error}"))
}

/// The path below the root as it is shown and ranked, with `/` on every system.
pub fn normalize_display_path(root: &Path, path: &Path) -> String {
    let shown = path.strip_prefix(root).unwrap_or(path).display().to_string();
    if std::path::MAIN_SEPARATOR == '/' {
        return shown;
    }
    shown.replace(std::path::MAIN_SEPARATOR, "/")
}

/// The bytes of the root-relative path when it is not valid Unicode, as
/// [`std::ffi::OsStr::as_encoded_bytes`] has them.
pub fn relative_raw_bytes(root: &Path, path: &Path) -> Option<Vec<u8>> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    if relative.to_str().is_some() {
        return None;
    }
    Some(relative.as_os_str().as_encoded_bytes().to_vec())
}

/// Hex encoding of raw path bytes, e.g. `61ff2e747874` for `b"a\xff.txt"`.
pub fn path_bytes_hex(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    for byte in raw {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Make a lossy display path unique by appending a short stable suffix that
/// encodes, per U+FFFD slot in the display string (left to right), what the
/// underlying bytes are: the hex of the invalid byte run that lossy decoding
/// replaced, or `-` when the name literally contains U+FFFD. Examples:
///
/// - `b"a\xff.txt"`           -> `a\u{FFFD}.txt#b=ff`
/// - `b"a\xffb\xfe\xfd.txt"`  -> `a\u{FFFD}b\u{FFFD}\u{FFFD}.txt#b=ff.fe.fd`
/// - literal `a\u{FFFD}.txt`  -> `a\u{FFFD}.txt#b=-`
/// - `b"a\xff\xef\xbf\xbd.txt"` -> `a\u{FFFD}\u{FFFD}.txt#b=ff.-`
///
/// This mapping is injective: a suffix is appended exactly when the display
/// contains U+FFFD, tokens never contain `#`, so the appended suffix is the
/// text after the LAST `#b=` in the output, and replaying the tokens over the
/// U+FFFD slots reconstructs the original bytes exactly. Distinct native
/// names therefore always render differently, so consumers that dedup on the
/// displayed path cannot silently drop a file, and a real UTF-8 file whose
/// literal name mimics a disambiguated display cannot collide with it.
/// Names without U+FFFD are returned unchanged, and the suffix is a
/// display-level annotation only: internal opens always use the native
/// `PathBuf`/raw bytes.
pub fn disambiguate_display_path(lossy: &str, raw: Option<&[u8]>) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let push_literals = |tokens: &mut Vec<String>, valid: &str| {
        for ch in valid.chars() {
            if ch == '\u{FFFD}' {
                tokens.push("-".to_string());
            }
        }
    };
    match raw {
        Some(raw) if std::str::from_utf8(raw).is_err() => {
            // The marks of the valid runs and the hex of the invalid ones, in
            // the order they are displayed.
            for run in raw.utf8_chunks() {
                push_literals(&mut tokens, run.valid());
                if !run.invalid().is_empty() {
                    tokens.push(path_bytes_hex(run.invalid()));
                }
            }
        }
        // Valid UTF-8 (or no raw bytes supplied): the name may still
        // literally contain U+FFFD, which must be marked so it cannot
        // impersonate a lossy-decoded name (or vice versa).
        _ => push_literals(&mut tokens, lossy),
    }
    if tokens.is_empty() {
        return lossy.to_string();
    }
    format!("{lossy}#b={}", tokens.join("."))
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
