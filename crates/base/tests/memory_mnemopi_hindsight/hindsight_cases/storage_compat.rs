//! Compatibility verification for Hindsight memory written by earlier releases:
//! the old folder-name project scope reached through `project_ids`, and the
//! durable outbox of a pre-key bank. Verification only; no product path lives
//! here, and the formats are kept for existing user data rather than renamed.

use super::{EnvHomeGuard, start_mock_hindsight_server};
use horon_agent_base::config::{HindsightConfig, HindsightScoping};
use horon_agent_base::memory_backends::{ProjectIdentity, hindsight};
use serde_json::json;

#[test]
fn hindsight_legacy_folder_scope_can_be_mapped_for_one_project() {
    let _home = EnvHomeGuard::new();
    let root = tempfile::tempdir().unwrap();
    let dir_a = root.path().join("team-a/api");
    let dir_b = root.path().join("team-b/api");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let id_a = ProjectIdentity::from_working_dir(Some(dir_a.to_str().unwrap()));
    let id_b = ProjectIdentity::from_working_dir(Some(dir_b.to_str().unwrap()));

    let cfg = HindsightConfig {
        api_url: "http://127.0.0.1:9".to_string(),
        ..Default::default()
    };
    let per_cfg = HindsightConfig {
        scoping: HindsightScoping::PerProject,
        ..cfg.clone()
    };

    // An explicit mapping restores a legacy folder-name scope for exactly this project.
    let mut legacy = cfg.clone();
    legacy
        .project_ids
        .insert(hindsight::default_project_key(&id_a), "api".to_string());
    assert_eq!(
        hindsight::HindsightBankScope::resolve(&id_a, &legacy).recall_tags,
        vec!["project:api".to_string()]
    );
    let mut legacy_per = per_cfg.clone();
    legacy_per.project_ids.clone_from(&legacy.project_ids);
    assert_eq!(
        hindsight::HindsightBankScope::resolve(&id_a, &legacy_per).bank_id,
        "omp-api"
    );
    assert_ne!(
        hindsight::HindsightBankScope::resolve(&id_b, &legacy).recall_tags,
        vec!["project:api".to_string()]
    );
}

#[tokio::test]
async fn hindsight_legacy_tag_and_per_project_outbox_are_recoverable_through_project_ids() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let (base_url, mock_state) = start_mock_hindsight_server().await;
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    // The old implementation used the sanitized folder label as its project identifier.
    let legacy = identity.label.clone();
    let default_key = hindsight::default_project_key(&identity);
    assert_ne!(legacy, default_key);

    // 1. per-project-tagged: old remote rows were tagged `project:<label>` in bank `omp`.
    let mut tagged = HindsightConfig {
        api_url: base_url.clone(),
        ..Default::default()
    };
    tagged.project_ids.insert(default_key.clone(), legacy.clone());
    let tagged_scope = hindsight::HindsightBankScope::resolve(&identity, &tagged);
    assert_eq!(tagged_scope.scoping, HindsightScoping::PerProjectTagged);
    assert_eq!(tagged_scope.bank_id, "omp");
    assert_eq!(tagged_scope.recall_tags, vec![format!("project:{legacy}")]);
    hindsight::recall(&identity, &tagged, "legacy tagged lookup")
        .await
        .unwrap();
    {
        let state = mock_state.lock().unwrap();
        assert_eq!(state.recall_banks, vec!["omp".to_string()]);
        assert_eq!(state.recall_bodies[0]["tags"], json!([format!("project:{legacy}")]));
    }

    // 2. per-project: old queued writes lived in bank `omp-<label>`.
    let legacy_bank = format!("omp-{legacy}");
    let legacy_outbox = hindsight::outbox::HindsightOutbox::for_destination(&base_url, &legacy_bank).unwrap();
    legacy_outbox
        .enqueue("Legacy queued project rule", None, Vec::new())
        .unwrap();
    let mut per_project = HindsightConfig {
        api_url: base_url.clone(),
        scoping: HindsightScoping::PerProject,
        ..Default::default()
    };
    per_project.project_ids.insert(default_key.clone(), legacy.clone());
    let per_scope = hindsight::HindsightBankScope::resolve(&identity, &per_project);
    assert_eq!(per_scope.bank_id, legacy_bank);
    let mapped_outbox = hindsight::outbox::HindsightOutbox::for_destination(&base_url, &per_scope.bank_id).unwrap();
    assert_eq!(mapped_outbox.dir(), legacy_outbox.dir());
    assert_eq!(mapped_outbox.counts().pending, 1);

    // Without the mapping this project uses another bank and leaves the legacy queue alone.
    let unconfigured = HindsightConfig {
        api_url: base_url.clone(),
        scoping: HindsightScoping::PerProject,
        ..Default::default()
    };
    let unconfigured_scope = hindsight::HindsightBankScope::resolve(&identity, &unconfigured);
    assert_ne!(unconfigured_scope.bank_id, legacy_bank);
    let untouched =
        hindsight::outbox::HindsightOutbox::for_destination(&base_url, &unconfigured_scope.bank_id).unwrap();
    assert_eq!(untouched.counts().pending, 0);
    assert_eq!(legacy_outbox.counts().pending, 1);

    // 3. Draining through the mapped scope picks up the existing queue and targets the legacy bank.
    let api = hindsight::client::HindsightApi::from_config(&per_project);
    let drained = mapped_outbox.drain(&api, &per_scope.bank_id, true).await.unwrap();
    assert_eq!(drained.sent, 1);
    assert_eq!(drained.deferred, 0);
    assert_eq!(mapped_outbox.counts().pending, 0);
    {
        let state = mock_state.lock().unwrap();
        assert_eq!(state.retained_banks, vec![legacy_bank]);
        assert_eq!(state.retained_batches.len(), 1);
        assert_eq!(
            state.retained_batches[0].1["items"][0]["content"],
            "Legacy queued project rule"
        );
    }
}
