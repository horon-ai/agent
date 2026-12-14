//! The area follows the session. The published projection belongs to one TUI.
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(super) fn key(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 160
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
        && !value.starts_with('.'))
    .then_some(value)
}

pub(super) fn read(path: &Path) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn save(path: &Path, value: Value) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing state directory"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(tmp, "{value}")?;
    tmp.persist(path)?;
    Ok(())
}

pub(super) struct Store {
    pub directory: PathBuf,
    projection: PathBuf,
    owner: u32,
}

impl Store {
    pub fn new(directory: PathBuf, terminal: &str) -> Option<Self> {
        let projection = directory.join("work-area").join(format!("{}.json", key(terminal)?));
        Some(Self {
            directory,
            projection,
            owner: std::process::id(),
        })
    }

    fn session_path(&self, session: &str) -> Option<PathBuf> {
        Some(self.directory.join("sessions").join(format!("{}.json", key(session)?)))
    }

    pub fn restore(&self, session: &str) -> Option<PathBuf> {
        let data = read(&self.session_path(session)?)?;
        let area = PathBuf::from(data["area"].as_str()?);
        area.is_absolute().then_some(area)
    }

    // Writers share a short file lock, including a leaving client checking
    // whether another process has already replaced its terminal projection.
    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.directory)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.directory.join("area.lock"))?;
        file.lock()?;
        Ok(file)
    }

    pub fn publish(&self, session: &str, area: &Path, freeze: bool) -> io::Result<PathBuf> {
        let _lock = self.lock()?;
        let mut area = area.to_owned();
        if freeze && let Some(file) = self.session_path(session) {
            if let Some(existing) = self.restore(session) {
                area = existing;
            } else {
                save(&file, json!({"area":area}))?;
            }
        }
        let name = area.file_name().and_then(|name| name.to_str()).unwrap_or("workspace");
        save(
            &self.projection,
            json!({"area":area,"name":name,"session":session,"pid":self.owner}),
        )?;
        Ok(area)
    }

    pub fn clear(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        if read(&self.projection).is_some_and(|v| v["pid"] == self.owner) {
            fs::remove_file(&self.projection)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn herdr_area_survives_resume_and_exit_cannot_clear_another_owner() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().into(), "t1").unwrap();
        let first = root.path().join("desktop");
        let second = root.path().join("agent");
        store.publish("s1", &first, true).unwrap();
        assert_eq!(store.publish("s1", &second, true).unwrap(), first);
        let mut other = Store::new(root.path().into(), "t1").unwrap();
        other.owner += 1;
        other.publish("s2", &second, true).unwrap();
        store.clear().unwrap();
        let path = root.path().join("work-area/t1.json");
        assert_eq!(read(&path).unwrap()["session"], "s2");
        other.clear().unwrap();
        assert!(!path.exists());
        assert_eq!(other.restore("s1").unwrap(), first);
        assert!(Store::new(root.path().into(), "../outside").is_none());
    }
}
