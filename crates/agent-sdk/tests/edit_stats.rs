//! Exercise the public SDK surface used by the desktop, not private API internals.
use horon_agent_sdk::{SessionEditStats, SessionInfo, enrich_sessions_from_edit_stats};
use serde_json::json;

fn session(id: &str) -> SessionInfo {
    serde_json::from_value(json!({"session_id": id, "status": "idle"})).unwrap()
}

#[test]
fn desktop_enrichment_reads_sidecars_and_preserves_api_values() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("edit-stats")).unwrap();
    let sidecar = dir.path().join("edit-stats/local.json");
    std::fs::write(&sidecar, r#"{"added":128,"removed":37,"approximate":false}"#).unwrap();
    let mut sessions = [session("local"), session("unknown")];
    enrich_sessions_from_edit_stats(&mut sessions, dir.path());
    assert_eq!(
        sessions[0].edit_stats,
        Some(SessionEditStats {
            added: 128,
            removed: 37,
            approximate: false,
        })
    );
    assert_eq!(sessions[1].edit_stats, None);

    std::fs::write(&sidecar, r#"{"added":256,"removed":74,"approximate":true}"#).unwrap();
    // A server-supplied value wins, but a fresh old-daemon response sees updates.
    enrich_sessions_from_edit_stats(&mut sessions, dir.path());
    assert_eq!(sessions[0].edit_stats.unwrap().added, 128);
    let mut fresh = [session("local")];
    enrich_sessions_from_edit_stats(&mut fresh, dir.path());
    assert_eq!(fresh[0].edit_stats.unwrap().added, 256);
    assert!(fresh[0].edit_stats.unwrap().approximate);
}
