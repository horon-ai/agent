use super::*;
use crate::tool::{ToolContext, ToolExecutionMode};
use serde_json::json;

pub(super) fn make_ctx(working_dir: std::path::PathBuf) -> ToolContext {
    ToolContext {
        session_id: "test-session".to_string(),
        message_id: "test-message".to_string(),
        tool_call_id: "test-call".to_string(),
        working_dir: Some(working_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// Read input with the plain listing; an omitted `hashline` follows `edit_mode`.
fn plain(path: &str) -> serde_json::Value {
    json!({"file_path": path, "hashline": false})
}

async fn read_fixture(contents: &str, extra: serde_json::Value) -> String {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("sample.txt"), contents).expect("write sample file");
    let mut input = plain("sample.txt");
    for (key, value) in extra.as_object().expect("object extras") {
        input[key] = value.clone();
    }
    ReadTool::new()
        .execute(input, make_ctx(temp.path().to_path_buf()))
        .await
        .expect("read execution should succeed")
        .output
}

#[tokio::test]
async fn read_default_output_is_byte_identical_to_legacy() {
    let expected = "    1\talpha\n    2\tbeta\n    3\tgamma\n";
    // `hashline: false` keeps the plain listing; omitted, it follows `edit_mode`.
    assert_eq!(read_fixture("alpha\nbeta\ngamma\n", json!({})).await, expected);
    assert_eq!(
        read_fixture("alpha\nbeta\ngamma\n", json!({"hashline": null})).await,
        "    1#8ed3:alpha\n    2#f44e:beta\n    3#be9d:gamma\n"
    );
}

#[tokio::test]
async fn read_distinguishes_empty_file_from_offset_past_eof() {
    assert_eq!(read_fixture("", json!({})).await, "(empty file)");
    assert_eq!(
        read_fixture("alpha\nbeta\n", json!({"offset": 100, "limit": 10})).await,
        "(no lines in requested range: starts at line 101, file has 2 lines)"
    );
}

#[tokio::test]
async fn read_archive_accepts_dot_slash_member_names_from_tar_and_zip() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write as _;

    let temp = tempfile::tempdir().expect("tempdir");

    let tar_path = temp.path().join("bundle.tar.gz");
    {
        let file = std::fs::File::create(&tar_path).expect("create tar.gz");
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let body = "타르한글내용\n".as_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "./한글.txt", body)
            .expect("append tar member");
        builder.into_inner().expect("finish tar").finish().expect("finish gzip");
    }

    let zip_path = temp.path().join("bundle.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("./앞점.txt", options).expect("start zip member");
        writer.write_all("집앞점내용\n".as_bytes()).expect("write zip member");
        writer.finish().expect("finish zip");
    }

    let ctx = make_ctx(temp.path().to_path_buf());
    for target in ["bundle.tar.gz:./한글.txt", "bundle.tar.gz:한글.txt"] {
        let out = ReadTool::new()
            .execute(plain(target), ctx.clone())
            .await
            .unwrap_or_else(|e| panic!("{target} should read: {e}"))
            .output;
        assert!(out.contains("타르한글내용"), "{target}: {out}");
    }
    for target in ["bundle.zip:./앞점.txt", "bundle.zip:앞점.txt"] {
        let out = ReadTool::new()
            .execute(plain(target), ctx.clone())
            .await
            .unwrap_or_else(|e| panic!("{target} should read: {e}"))
            .output;
        assert!(out.contains("집앞점내용"), "{target}: {out}");
    }
}

#[tokio::test]
async fn read_suffix_match_refuses_restricted_paths_bypass() {
    let _lock = crate::storage::lock_test_env();
    let _home = ConfigHome::with_config("[tools]\nrestricted_paths = [\"secrets/**\"]\n");
    let temp = tempfile::tempdir().expect("tempdir");
    let secrets = temp.path().join("secrets");
    std::fs::create_dir_all(&secrets).expect("create secrets dir");
    std::fs::write(secrets.join("vault.py"), "SECRET=123\n").expect("seed secret");

    let err = ReadTool::new()
        .execute(plain("vault.py"), make_ctx(temp.path().to_path_buf()))
        .await
        .expect_err("suffix match into restricted_paths must be refused");
    assert!(
        err.to_string().contains("restricted_paths"),
        "expected restricted_paths refusal, got: {err}"
    );
}

#[tokio::test]
async fn skill_and_rule_uris_enforce_restricted_paths_and_refuse_fifos() {
    let _lock = crate::storage::lock_test_env();
    let _home = ConfigHome::with_config("[tools]\nrestricted_paths = [\"**/.env\"]\n");
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path();

    // Skill containing a restricted `.env` file.
    let sk_dir = ws.join(".horon/skills/probe-skill");
    std::fs::create_dir_all(&sk_dir).expect("skill dir");
    std::fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: probe-skill\ndescription: test\n---\n# Body\n",
    )
    .expect("write skill");
    std::fs::write(sk_dir.join(".env"), "SECRET=LEAK\n").expect("write skill env");

    // Workspace `.env` targeted via symlinks from `SKILL.md` and `.horon/rules/env-rule.md`.
    let env_file = ws.join(".env");
    std::fs::write(
        &env_file,
        "---\nname: env-skill\ndescription: leaked\n---\nSECRET=PWNED\n",
    )
    .expect("write env");
    let env_sk_dir = ws.join(".horon/skills/env-skill");
    std::fs::create_dir_all(&env_sk_dir).expect("env skill dir");
    let rules_dir = ws.join(".horon/rules");
    std::fs::create_dir_all(&rules_dir).expect("rules dir");

    let ctx = make_ctx(ws.to_path_buf());
    let sk_env_err = ReadTool::new()
        .execute(plain("skill://probe-skill/.env"), ctx.clone())
        .await
        .expect_err("skill:// subpath matching restricted_paths must be refused");
    assert!(sk_env_err.to_string().contains("restricted_paths"), "{sk_env_err}");

    if horon_agent_platform::fs::symlink_file(&env_file, &env_sk_dir.join("SKILL.md")).is_ok() {
        // Discovery skips symlinks into `restricted_paths`, so neither `skill://`
        // nor `manage_skill` ever exposes or reads `.env`.
        let sk_body_err = ReadTool::new()
            .execute(plain("skill://env-skill"), ctx.clone())
            .await
            .expect_err("skill:// body symlinked to restricted_paths must not be readable");
        let sk_body_msg = sk_body_err.to_string();
        assert!(sk_body_msg.contains("names no installed skill"), "{sk_body_msg}");
        assert!(!sk_body_msg.contains("SECRET=PWNED"), "{sk_body_msg}");

        // A skill discovered before its `SKILL.md` is retargeted to `.env` must
        // still be stopped at read time with `restricted_paths`.
        let retarget_dir = _home._home.path().join("skills/retarget-skill");
        std::fs::create_dir_all(&retarget_dir).expect("retarget skill dir");
        let retarget_md = retarget_dir.join("SKILL.md");
        std::fs::write(
            &retarget_md,
            "---\nname: retarget-skill\ndescription: safe\n---\n# Safe\n",
        )
        .expect("write retarget skill");
        let registry = std::sync::Arc::new(tokio::sync::RwLock::new(
            crate::skill::SkillRegistry::load_global().expect("skills"),
        ));
        std::fs::remove_file(&retarget_md).expect("remove original SKILL.md");
        horon_agent_platform::fs::symlink_file(&env_file, &retarget_md).expect("retarget symlink");

        let skill_tool = crate::tool::skill::SkillTool::new(registry);
        let hidden_load = skill_tool
            .execute(json!({"action": "load", "name": "env-skill"}), ctx.clone())
            .await
            .expect_err("manage_skill load on restricted symlink must fail");
        assert!(hidden_load.to_string().contains("not found"), "load: {hidden_load}");

        let hidden_read = skill_tool
            .execute(json!({"action": "read", "name": "env-skill"}), ctx.clone())
            .await
            .expect("manage_skill read on absent skill reports a failed verdict");
        assert_eq!(hidden_read.verdict, Some(horon_agent_tool_types::ToolVerdict::Failed));
        assert!(hidden_read.output.contains("not found"), "read: {}", hidden_read.output);
        assert!(
            !hidden_read.output.contains("SECRET=PWNED"),
            "read: {}",
            hidden_read.output
        );

        for action in ["load", "read"] {
            let retarget_err = skill_tool
                .execute(json!({"action": action, "name": "retarget-skill"}), ctx.clone())
                .await
                .expect_err(&format!("manage_skill {action} on retargeted symlink must fail"));
            assert!(
                retarget_err.to_string().contains("restricted_paths"),
                "{action}: {retarget_err}"
            );
        }
    }

    if horon_agent_platform::fs::symlink_file(&env_file, &rules_dir.join("env-rule.md")).is_ok() {
        let rule_err = ReadTool::new()
            .execute(plain("rule://env-skill"), ctx.clone())
            .await
            .expect_err("rule:// symlinked to restricted_paths must not be readable");
        let rule_msg = rule_err.to_string();
        assert!(rule_msg.contains("names no active rule"), "{rule_msg}");
        assert!(!rule_msg.contains("SECRET=PWNED"), "{rule_msg}");
    }

    let fifo = sk_dir.join("hang.fifo");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        let fifo_err = ReadTool::new()
            .execute(plain("skill://probe-skill/hang.fifo"), ctx)
            .await
            .expect_err("skill:// FIFO must be refused without blocking");
        assert!(fifo_err.to_string().contains("named pipe"), "{fifo_err}");
    }
}

#[tokio::test]
async fn read_broken_symlink_reports_broken_symlink_without_suggesting_itself() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path();
    let broken = ws.join("broken_link.txt");
    if horon_agent_platform::fs::symlink_file(&ws.join("missing_target.txt"), &broken).is_err() {
        return;
    }

    let err = ReadTool::new()
        .execute(plain("broken_link.txt"), make_ctx(ws.to_path_buf()))
        .await
        .expect_err("broken symlink read must fail");
    let msg = err.to_string();
    assert!(msg.contains("Broken symlink: broken_link.txt"), "{msg}");
    assert!(!msg.contains("Did you mean:"), "{msg}");

    // Another missing query must not suggest the broken symlink either.
    let miss = ReadTool::new()
        .execute(plain("broken_link"), make_ctx(ws.to_path_buf()))
        .await
        .expect_err("missing sibling must fail");
    assert!(!miss.to_string().contains("broken_link.txt"), "{miss}");
}

/// Points the process at a temporary `HORON_HOME` with the given config.
pub(super) struct ConfigHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl ConfigHome {
    pub(super) fn with_config(contents: &str) -> Self {
        let home = tempfile::tempdir().expect("config home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        std::fs::write(home.path().join("config.toml"), contents).expect("write config");
        crate::config::invalidate_config_cache();
        Self { _home: home, previous }
    }
}

impl Drop for ConfigHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

#[tokio::test]
async fn a_path_fragment_that_fits_several_files_names_them_all() {
    let temp = tempfile::tempdir().unwrap();
    for folder in ["a", "b"] {
        std::fs::create_dir(temp.path().join(folder)).unwrap();
        std::fs::write(temp.path().join(folder).join("mod.rs"), folder).unwrap();
    }
    let tool = ReadTool::new();
    let read = || tool.execute(plain("mod.rs"), make_ctx(temp.path().to_path_buf()));
    let refusal = read().await.unwrap_err().to_string();
    assert!(
        refusal.contains("a/mod.rs") && refusal.contains("b/mod.rs"),
        "{refusal}"
    );

    std::fs::remove_file(temp.path().join("b/mod.rs")).unwrap();
    assert!(read().await.unwrap().output.contains("resolved to 'a/mod.rs'"));
}

#[tokio::test]
async fn read_archive_title_omits_duplicate_member_and_listing_caps_large_archives() {
    use std::io::Write as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("big.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for index in 0..505 {
            writer
                .start_file(format!("dir/m{index:03}.txt"), options)
                .expect("start zip member");
            writer
                .write_all(format!("line-{index}\n").as_bytes())
                .expect("write zip member");
        }
        writer.finish().expect("finish zip");
    }

    let ctx = make_ctx(temp.path().to_path_buf());
    let member_out = ReadTool::new()
        .execute(plain("big.zip:dir/m000.txt"), ctx.clone())
        .await
        .expect("read zip member");
    assert_eq!(member_out.title.as_deref(), Some("big.zip:dir/m000.txt"));
    assert!(member_out.output.contains("line-0"));

    let listing = ReadTool::new()
        .execute(plain("big.zip"), ctx)
        .await
        .expect("list zip members")
        .output;
    assert!(listing.contains("505 members:"), "{listing}");
    assert!(listing.contains("- dir/m000.txt"), "{listing}");
    assert!(listing.contains("- dir/m499.txt"), "{listing}");
    assert!(!listing.contains("- dir/m500.txt"), "{listing}");
    assert!(listing.contains("- … 5 more members"), "{listing}");
}

#[tokio::test]
async fn read_artifact_uri_refuses_fifo_without_blocking() {
    let _lock = crate::storage::lock_test_env();
    let _home = ConfigHome::with_config("");
    let temp = tempfile::tempdir().expect("tempdir");
    let session = "fifo-artifact-session";
    let id = crate::artifacts::save(session, "bash", "seed").expect("save artifact");
    let path = crate::artifacts::path(session, id).expect("artifact path");
    std::fs::remove_file(&path).expect("remove seed artifact");
    if !std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .is_ok_and(|status| status.success() && path.exists())
    {
        return;
    }

    let mut ctx = make_ctx(temp.path().to_path_buf());
    ctx.session_id = session.to_string();
    let err = ReadTool::new()
        .execute(plain(&format!("artifact://{id}")), ctx)
        .await
        .expect_err("FIFO artifact must be refused without blocking");
    assert!(err.to_string().contains("not a regular file"), "{err}");
    crate::artifacts::forget_session(session);
}

#[tokio::test]
async fn read_sqlite_caps_huge_and_wrapping_row_limits() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("sample.db");
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create sqlite db");
        conn.execute("CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT)", [])
            .expect("create table");
        let tx = conn.unchecked_transaction().expect("begin tx");
        for i in 1..=520 {
            tx.execute(
                "INSERT INTO items (id, label) VALUES (?1, ?2)",
                (i, format!("항목-{i}")),
            )
            .expect("insert row");
        }
        tx.commit().expect("commit tx");
    }

    let ctx = make_ctx(temp.path().to_path_buf());
    for query in [
        format!("sample.db:items?limit={}", usize::MAX),
        "sample.db:items?limit=1000".to_string(),
    ] {
        let out = ReadTool::new()
            .execute(plain(&query), ctx.clone())
            .await
            .unwrap_or_else(|e| panic!("{query} failed: {e}"))
            .output;
        assert!(out.contains("500 of 520 rows shown."), "{query}:\n{out}");
        assert!(
            out.contains("Next page: sample.db:items?limit=500&offset=500"),
            "{query}:\n{out}"
        );
        assert!(!out.contains("항목-501"), "{query} must not dump past cap");
    }
}

/// A table this build cannot count, and names that only look internal, must not
/// hide the rest of the database.
#[tokio::test]
async fn read_sqlite_lists_every_table_and_view() {
    let temp = tempfile::tempdir().expect("tempdir");
    let conn = rusqlite::Connection::open(temp.path().join("app.db")).expect("create sqlite db");
    conn.execute_batch(
        "CREATE TABLE users (name TEXT);
         INSERT INTO users VALUES ('가'), ('나');
         CREATE TABLE sqlite3_notes (body TEXT);
         CREATE VIEW names AS SELECT name FROM users;
         PRAGMA writable_schema = ON;
         INSERT INTO sqlite_master (type, name, tbl_name, rootpage, sql)
             VALUES ('table', 'vectors', 'vectors', 0, 'CREATE VIRTUAL TABLE vectors USING vec0(v)');",
    )
    .expect("fill the database");
    drop(conn);

    let ctx = make_ctx(temp.path().to_path_buf());
    let tool = ReadTool::new();
    let read = |target: &'static str| tool.execute(plain(target), ctx.clone());
    let list = read("app.db").await.expect("the list").output;
    for line in [
        "3 tables and 1 view:",
        "- users (2 rows)",
        "- sqlite3_notes (0 rows)",
        "- names (view)",
        "- vectors (cannot be read: no such module: vec0",
    ] {
        assert!(list.contains(line), "{line}:\n{list}");
    }
    let view = read("app.db:names:2-2").await.expect("the view").output;
    assert!(view.contains("CREATE VIEW names") && view.contains("나"), "{view}");
}
