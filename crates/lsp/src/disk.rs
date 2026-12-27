//! What a workspace looks like on disk, to tell a server what changed there.
//!
//! gopls and pyright go by what the editor tells them about files that are not
//! open. Nothing here watches the disk: the caller compares two looks at it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::server::ServerSpec;

/// `FileChangeType` of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Created = 1,
    Changed = 2,
    Deleted = 3,
}

/// The files a server cares about, with what tells one version from another.
#[derive(Debug, Default)]
pub(crate) struct Snapshot(HashMap<PathBuf, (SystemTime, u64)>);

impl Snapshot {
    /// Look at every file below `root` that `spec` reads and git doesn't ignore.
    pub(crate) fn take(root: &Path, spec: &ServerSpec) -> Self {
        let walk = ignore::WalkBuilder::new(root).require_git(false).build();
        let files = walk.flatten().filter_map(|entry| {
            let path = entry.path();
            let reads = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| spec.extensions.contains(&extension))
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| spec.root_markers.contains(&name));
            if !reads {
                return None;
            }
            // One that is gone by now reads as removed.
            let Ok(metadata) = entry.metadata() else {
                return None;
            };
            let Ok(modified) = metadata.modified() else {
                return None;
            };
            metadata
                .is_file()
                .then(|| (path.to_path_buf(), (modified, metadata.len())))
        });
        Self(files.collect())
    }

    /// What happened between `before` and this look.
    pub(crate) fn changes_since(&self, before: &Self) -> Vec<(PathBuf, Change)> {
        let mut changes: Vec<_> = self
            .0
            .iter()
            .filter_map(|(path, now)| match before.0.get(path) {
                None => Some((path.clone(), Change::Created)),
                Some(then) if then != now => Some((path.clone(), Change::Changed)),
                Some(_) => None,
            })
            .collect();
        let gone = before.0.keys().filter(|path| !self.0.contains_key(*path));
        changes.extend(gone.map(|path| (path.clone(), Change::Deleted)));
        changes.sort_by(|(one, _), (other, _)| one.cmp(other));
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_look_tells_new_changed_and_removed_files() {
        let folder = tempfile::tempdir().expect("a folder");
        let write = |name: &str, text: &str| std::fs::write(folder.path().join(name), text).expect("a file");
        let spec = crate::server_for_name("pyright").expect("pyright");
        write(".gitignore", "skipped.py\n");
        for name in ["same.py", "changed.py", "removed.py"] {
            write(name, "one");
        }
        let before = Snapshot::take(folder.path(), spec);

        write("changed.py", "longer");
        write("new.py", "");
        write("skipped.py", "");
        write("notes.txt", "");
        write("pyproject.toml", "");
        std::fs::remove_file(folder.path().join("removed.py")).expect("removed");
        let changes = Snapshot::take(folder.path(), spec).changes_since(&before);

        let expected = [
            ("changed.py", Change::Changed),
            ("new.py", Change::Created),
            ("pyproject.toml", Change::Created),
            ("removed.py", Change::Deleted),
        ];
        assert_eq!(
            changes,
            expected.map(|(name, change)| (folder.path().join(name), change))
        );
    }
}
