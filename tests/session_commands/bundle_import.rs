use super::*;

#[test]
fn divergent_bundle_import_retains_both_full_tips_before_reporting_conflict() {
    fn append_branch(home: &Path, id: &store::SessionId, parent: store::EventId, count: usize) -> store::EventId {
        let mut writer = store::BlockingWriter::open(paths(home), id.clone()).expect("open test session");
        let mut tip = parent;
        let origin = store::new_origin_id();
        for i in 0..count {
            let next = store::new_event_id();
            let event = store::EventDraft::new(
                id.clone(),
                next.clone(),
                Some(tip),
                origin.clone(),
                store::Timestamp::UNIX_EPOCH,
                store::EventKind::parse("Future-Event"),
                json!({"index": i}),
            )
            .seal()
            .expect("canonical extension event");
            writer.append(&event).expect("append extension event");
            tip = next;
        }
        tip
    }

    let sandbox = Sandbox::new("bundle-conflict");
    let source = sandbox.home("source");
    let destination = sandbox.home("destination");
    let seed = sandbox.path().join("seed");
    let seed_arg = seed.to_str().expect("UTF-8 path");
    let bundle = sandbox.path().join("bundle");
    let bundle_arg = bundle.to_str().expect("UTF-8 path");
    let id = session_id("old");
    write_legacy(&source, "old");
    assert_ok(&sandbox.migrate(&source, "old"));
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", seed_arg]));
    assert_ok(&sandbox.run(&destination, &["sessions", "import", seed_arg]));
    let common = store::EventGraph::open(&paths(&source), &id)
        .expect("source graph")
        .heads()[0]
        .clone();
    let source_tip = append_branch(&source, &id, common.clone(), 260);
    let destination_tip = append_branch(&destination, &id, common, 1);
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", bundle_arg]));
    assert!(
        bundle.join("pages/00001.json").is_file(),
        "fixture must have multiple pages"
    );

    for _ in 0..2 {
        let output = sandbox.run(&destination, &["sessions", "import", bundle_arg, "--json"]);
        assert_refused(&output, "diverged replica heads retained after importing 2 pages");
        let graph = store::EventGraph::open(&paths(&destination), &id).expect("restored graph");
        let mut expected = vec![source_tip.clone(), destination_tip.clone()];
        expected.sort();
        assert_eq!(graph.heads(), expected);
    }
}

#[test]
fn malformed_later_bundle_page_is_refused_before_importing_any_original() {
    let sandbox = Sandbox::new("bundle-preflight");
    let source = sandbox.home("source");
    let bundle = sandbox.path().join("bundle");
    let bundle_arg = bundle.to_str().expect("UTF-8 path");
    write_legacy(&source, "old");
    assert_ok(&sandbox.migrate(&source, "old"));
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", bundle_arg]));

    let manifest_path = bundle.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["pages"], 1);
    let good_page = fs::read(bundle.join("pages/00000.json")).unwrap();
    let second = bundle.join("pages/00001.json");
    manifest["pages"] = json!(2);
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let empty = sandbox.home("missing-page");
    let prior = tree(&empty.join("sessions"));
    assert_refused(
        &sandbox.run(&empty, &["sessions", "import", bundle_arg]),
        "cannot read bundle page 1",
    );
    assert_eq!(tree(&empty.join("sessions")), prior, "no originals from the first page");

    fs::write(&second, b"{").unwrap();
    let bad_json = sandbox.home("invalid-json");
    let prior = tree(&bad_json.join("sessions"));
    assert_refused(
        &sandbox.run(&bad_json, &["sessions", "import", bundle_arg]),
        "invalid bundle page 1",
    );
    assert_eq!(tree(&bad_json.join("sessions")), prior);

    let mut page: Value = serde_json::from_slice(&good_page).unwrap();
    page["session_id"] = json!("other");
    fs::write(&second, serde_json::to_vec(&page).unwrap()).unwrap();
    let wrong_session = sandbox.home("wrong-session");
    let prior = tree(&wrong_session.join("sessions"));
    assert_refused(
        &sandbox.run(&wrong_session, &["sessions", "import", bundle_arg]),
        "bundle page 1 belongs to",
    );
    assert_eq!(tree(&wrong_session.join("sessions")), prior);
}

#[test]
fn truncated_bundle_cannot_succeed_with_the_wrong_final_head() {
    let sandbox = Sandbox::new("bundle-head");
    let source = sandbox.home("source");
    let bundle = sandbox.path().join("bundle");
    let bundle_arg = bundle.to_str().expect("UTF-8 path");
    write_legacy(&source, "old");
    assert_ok(&sandbox.migrate(&source, "old"));
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", bundle_arg]));
    let path = bundle.join("pages/00000.json");
    let mut page: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    page["events"].as_array_mut().unwrap().truncate(1);
    page["next_cursor"] = json!("export-continuation");
    for (label, message) in [
        ("with-cursor", "last page still advertises another page"),
        ("without-cursor", "missing 1 declared head event"),
    ] {
        if label == "without-cursor" {
            page["next_cursor"] = Value::Null;
        }
        fs::write(&path, serde_json::to_vec(&page).unwrap()).unwrap();
        let destination = sandbox.home(label);
        let prior = tree(&destination.join("sessions"));
        assert_refused(&sandbox.run(&destination, &["sessions", "import", bundle_arg]), message);
        assert_eq!(tree(&destination.join("sessions")), prior);
    }
}
