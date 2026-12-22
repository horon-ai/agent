use super::helpers::*;
use horon_agent_session_store::legacy::MigrationOutcome;
use horon_agent_session_store::*;

#[test]
fn corrupt_primary_and_backup_fail_without_healing() {
    // Given two corrupt candidates and a valid diagnostic pre-wipe file.
    let home = fixture();
    put(&home, "sessions/old.json", b"{broken");
    put(&home, "sessions/old.bak", b"{also broken");
    put(
        &home,
        "sessions/old.json.pre-wipe-1.bak",
        &serde_json::to_vec(&snapshot()).unwrap(),
    );
    let before = hashes(&home);
    // When migration is attempted.
    let error = source(&home).migrate(&paths(&home)).unwrap_err();
    // Then corruption is explicit and every byte is retained.
    assert_eq!(error.code, StoreErrorCode::CorruptLegacy);
    assert!(!home.join("sessions/old").exists());
    preserved(&home, &before);
}

#[test]
fn a_session_moves_only_once_its_owner_is_gone() {
    // Given a legacy session that a running process still owns.
    let home = fixture();
    let owner = "active_pids/old";
    put(&home, owner, std::process::id().to_string().as_bytes());
    // When migration is attempted, then it waits for that owner.
    let error = source(&home).migrate(&paths(&home)).unwrap_err();
    assert_eq!(error.code, StoreErrorCode::Busy);
    assert!(!home.join("sessions/old").exists());
    // And once the owner has ended, the session moves.
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    put(&home, owner, ended.id().to_string().as_bytes());
    let report = source(&home).migrate(&paths(&home)).unwrap();
    assert_eq!(report.outcome, MigrationOutcome::Published);
    assert_eq!(view(&home).messages().len(), 3);
}
