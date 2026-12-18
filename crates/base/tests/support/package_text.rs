//! Package text resources (`SKILL.md`, rules, prompts) as session inputs.
//!
//! Every case installs real plugin packages into a temporary horon home through
//! the real catalog and manifest validation, then drives the loaders a session
//! uses. Nothing here reads or writes the operator's home: `HOME` and
//! `HORON_HOME` both point at the case's temporary directory while it runs.

use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use horon_agent_base::packages::{InstallRequest, PackageRecord, PackageScope, PackageStore, PackageTextCache};
use horon_agent_base::prompt::{SplitSystemPrompt, append_package_rules};
use horon_agent_base::skill::SkillRegistry;
use horon_agent_platform::fs::make_owner_writable;
use horon_agent_platform::set_permissions_executable;
use tempfile::{TempDir, tempdir};

// ---------------------------------------------------------------------------
// Isolated home
// ---------------------------------------------------------------------------

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// A temporary `HOME` and `HORON_HOME`, held for the duration of one case.
///
/// The temporary home is the package store, the global skill and prompt source
/// and the `AGENTS.md` ancestor all at once. The environment is process-wide, so
/// the lock serializes the cases that set it.
struct TempHome {
    dir: TempDir,
    previous_home: Option<std::ffi::OsString>,
    previous_horon_home: Option<std::ffi::OsString>,
    _lock: MutexGuard<'static, ()>,
}

/// Serialize a case that spawns a child process with the cases that redirect
/// `HOME` and `HORON_HOME`, so no spawn observes the environment mid-change.
pub(super) fn hold_env() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TempHome {
    fn new() -> Self {
        let lock = hold_env();
        let dir = tempdir().expect("a temporary home");
        let previous_home = std::env::var_os("HOME");
        let previous_horon_home = std::env::var_os("HORON_HOME");
        unsafe {
            std::env::set_var("HOME", dir.path());
            std::env::set_var("HORON_HOME", dir.path());
        }
        Self {
            dir,
            previous_home,
            previous_horon_home,
            _lock: lock,
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn store(&self) -> PackageStore {
        PackageStore::for_horon_home(self.path())
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        unsafe {
            match self.previous_home.take() {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
            match self.previous_horon_home.take() {
                Some(value) => std::env::set_var("HORON_HOME", value),
                None => std::env::remove_var("HORON_HOME"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Plugin fixtures
// ---------------------------------------------------------------------------

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => panic!("package_text needs a supported runner, got {os}/{arch}"),
    }
}

fn binary_name() -> &'static str {
    if std::env::consts::OS == "windows" {
        "bin/child.exe"
    } else {
        "bin/child"
    }
}

/// A minimal executable whose header satisfies the host's native-target check.
///
/// These packages are installed, never started, so the bytes only need to be the
/// kind of file the validator requires.
fn write_binary(path: &Path, target: &str) {
    let bytes = if target.ends_with("-darwin") {
        mach_o(target.starts_with("aarch64-"))
    } else if target.ends_with("-gnu") {
        elf(target.starts_with("aarch64-"))
    } else {
        pe(target.starts_with("aarch64-"))
    };
    fs::write(path, bytes).expect("write the fixture executable");
    set_permissions_executable(path).expect("mark the fixture executable");
}

fn mach_o(arm64: bool) -> Vec<u8> {
    let cpu: u32 = if arm64 { 0x0100_000c } else { 0x0100_0007 };
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0xfeed_facfu32.to_le_bytes());
    bytes.extend_from_slice(&cpu.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&24u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    // LC_BUILD_VERSION with platform 1 (macOS).
    bytes.extend_from_slice(&0x32u32.to_le_bytes());
    bytes.extend_from_slice(&24u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 32]);
    bytes
}

fn elf(arm64: bool) -> Vec<u8> {
    let machine: u16 = if arm64 { 183 } else { 62 };
    let loader: &[u8] = if arm64 {
        b"/lib/ld-linux-aarch64.so.1\0"
    } else {
        b"/lib64/ld-linux-x86-64.so.2\0"
    };
    let program_offset: usize = 64;
    let interpreter_offset: u64 = 120;
    let mut bytes = vec![0u8; interpreter_offset as usize];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[7] = 0;
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes[20..24].copy_from_slice(&[1, 0, 0, 0]);
    bytes[24..32].copy_from_slice(&0x0040_1000u64.to_le_bytes());
    bytes[32..40].copy_from_slice(&(program_offset as u64).to_le_bytes());
    bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    bytes[program_offset..program_offset + 4].copy_from_slice(&3u32.to_le_bytes());
    bytes[program_offset + 8..program_offset + 16].copy_from_slice(&interpreter_offset.to_le_bytes());
    bytes[program_offset + 32..program_offset + 40].copy_from_slice(&(loader.len() as u64).to_le_bytes());
    bytes.extend_from_slice(loader);
    bytes
}

fn pe(arm64: bool) -> Vec<u8> {
    let machine: u16 = if arm64 { 0xaa64 } else { 0x8664 };
    let mut bytes = vec![0u8; 64];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
    bytes.extend_from_slice(b"PE\0\0");
    bytes.extend_from_slice(&machine.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 12]);
    bytes.extend_from_slice(&112u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&0x020bu16.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 110]);
    bytes.extend_from_slice(&[0u8; 40]);
    bytes
}

/// What one fixture plugin declares.
#[derive(Default)]
struct Spec<'a> {
    /// `(declared frontmatter name, body)`.
    skills: Vec<(&'a str, &'a str)>,
    /// `(file name under `resources/rules/`, text)`.
    rules: Vec<(&'a str, &'a str)>,
    /// `(file name under `resources/prompts/`, text)`.
    prompts: Vec<(&'a str, &'a str)>,
    /// Extra `rules` entries written verbatim, for path-escape cases.
    raw_rules: Vec<&'a str>,
}

fn quoted_list(prefix: &str, entries: &[String]) -> String {
    if entries.is_empty() {
        String::new()
    } else {
        let list = entries
            .iter()
            .map(|entry| format!("\"{entry}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{prefix} = [{list}]\n")
    }
}

/// A plugin package directory that the installer accepts.
fn plugin_source(id: &str, version: &str, spec: &Spec<'_>) -> TempDir {
    let root = tempdir().expect("fixture directory");
    let extension = root.path().join("extension");
    fs::create_dir_all(extension.join("bin")).expect("create the fixture binary directory");
    write_binary(
        &extension
            .join("bin")
            .join(Path::new(binary_name()).file_name().unwrap()),
        host_target(),
    );
    fs::write(
        extension.join("extension.toml"),
        format!(
            r#"
schema_version = 1
id = "{id}"
version = "{version}"
name = "Package {id}"
protocol = "1.0"
[targets]
{target} = "{binary}"
"#,
            target = host_target(),
            binary = binary_name(),
        ),
    )
    .expect("write extension.toml");

    let mut skill_paths = Vec::new();
    for (name, body) in &spec.skills {
        let path = format!("resources/skills/{name}/SKILL.md");
        let file = root.path().join(&path);
        fs::create_dir_all(file.parent().unwrap()).expect("create the skill directory");
        fs::write(
            &file,
            format!("---\nname: {name}\ndescription: Package {id} skill {name}.\n---\n\n{body}\n"),
        )
        .expect("write SKILL.md");
        skill_paths.push(path);
    }
    let mut rule_paths = Vec::new();
    for (name, text) in &spec.rules {
        let path = format!("resources/rules/{name}");
        write_resource(root.path(), &path, text);
        rule_paths.push(path);
    }
    rule_paths.extend(spec.raw_rules.iter().map(|raw| (*raw).to_owned()));
    let mut prompt_paths = Vec::new();
    for (name, text) in &spec.prompts {
        let path = format!("resources/prompts/{name}");
        write_resource(root.path(), &path, text);
        prompt_paths.push(path);
    }
    let resources = format!(
        "{}{}{}",
        quoted_list("skills", &skill_paths),
        quoted_list("rules", &rule_paths),
        quoted_list("prompts", &prompt_paths),
    );
    fs::write(
        root.path().join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "{id}"
version = "{version}"
name = "Package {id}"
extension = "extension/extension.toml"

[resources]
{resources}"#,
        ),
    )
    .expect("write plugin.toml");
    root
}

fn write_resource(root: &Path, relative: &str, text: &str) {
    let file = root.join(relative);
    fs::create_dir_all(file.parent().unwrap()).expect("create the resource directory");
    fs::write(file, text).expect("write the resource file");
}

fn install(store: &PackageStore, source: &Path, scope: PackageScope) -> PackageRecord {
    store
        .install(InstallRequest::new(source, scope))
        .expect("install the fixture plugin")
}

// ---------------------------------------------------------------------------
// Generation visibility
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Escapes, citations and tampering
// ---------------------------------------------------------------------------

#[test]
fn package_text_rejects_escaping_paths_citations_and_tampered_copies() {
    let home = TempHome::new();
    let store = home.store();
    fs::write(home.path().join("outside-secret.txt"), "CITATION_OUTSIDE_SECRET").expect("write the outside file");

    // A declared path that leaves the package, or names an absolute path, fails
    // install: the file outside the copy is never read.
    for raw in ["../outside-secret.txt", "/etc/passwd"] {
        let escaped = plugin_source(
            "escape-alpha",
            "1.0.0",
            &Spec {
                raw_rules: vec![raw],
                ..Spec::default()
            },
        );
        assert!(
            store
                .install(InstallRequest::new(escaped.path(), PackageScope::Global))
                .is_err(),
            "{raw} must not install as a package resource"
        );
    }

    // A citation inside package text stays literal: installing the package does
    // not expand `@path`, so it cannot pull an outside file into the prompt.
    let citation = "See @../outside-secret.txt and @/etc/passwd for more.";
    let source = plugin_source(
        "cite-alpha",
        "1.0.0",
        &Spec {
            skills: vec![("cite", citation)],
            rules: vec![("cite.md", citation)],
            prompts: vec![("cite.md", citation)],
            ..Spec::default()
        },
    );
    let record = install(&store, source.path(), PackageScope::Global);
    let cache = PackageTextCache::new();
    let resources = cache.load(&store, None, std::iter::once(&record));

    let mut split = SplitSystemPrompt::default();
    append_package_rules(&mut split, &resources);
    assert!(split.static_part.contains(citation), "the citation is kept as text");
    assert!(
        !split.static_part.contains("CITATION_OUTSIDE_SECRET"),
        "no file outside the package reaches the prompt"
    );
    assert_eq!(resources.prompt("cite-alpha--cite"), Some(citation));

    let composed = SkillRegistry::with_package_skills(&SkillRegistry::default(), &resources);
    assert_eq!(
        composed
            .get("cite-alpha--cite")
            .expect("the package skill is listed")
            .body()
            .expect("read the installed body")
            .as_ref(),
        citation
    );

    // Editing the installed copy after install leaves the recorded hash wrong,
    // so the next load rejects that package's resources.
    let digest = record.digest.clone().expect("the record names its copy");
    let rule = store.store_dir().join(digest).join("resources/rules/cite.md");
    let permissions = fs::metadata(&rule).expect("inspect the published rule").permissions();
    make_owner_writable(&rule, permissions).expect("thaw the published rule");
    fs::write(&rule, "TAMPERED_RULE_TEXT").expect("tamper with the published rule");

    let after = cache.load(&store, None, std::iter::once(&record));
    assert!(
        after.rejection("cite-alpha").is_some(),
        "a copy whose bytes moved is rejected: {:?}",
        after.rejection("cite-alpha")
    );
    assert!(after.package("cite-alpha").is_none());
    assert!(after.rules().next().is_none());
    assert!(after.prompt("cite-alpha--cite").is_none());
}

// ---------------------------------------------------------------------------
// Removal and replacement
// ---------------------------------------------------------------------------
