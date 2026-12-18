use super::helpers::*;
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
