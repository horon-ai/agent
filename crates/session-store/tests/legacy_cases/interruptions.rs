use super::helpers::*;
use horon_agent_session_store::legacy::*;
use horon_agent_session_store::*;
#[test]
fn every_publication_sync_error_refuses_ack_and_can_resume() {
    // Given real filesystem I/O with one failed sync boundary per fixture.
    for point in [
        MigrationPoint::OriginalsSync,
        MigrationPoint::ManifestSync,
        MigrationPoint::StageDirectorySync,
        MigrationPoint::ParentSync,
        MigrationPoint::ParentSynced,
        MigrationPoint::ReceiptSync,
        MigrationPoint::ReceiptDirectorySync,
    ] {
        let home = fixture();
        let before = hashes(&home);
        // When the selected boundary reports ENOSPC.
        let error = source(&home)
            .migrate_with_hook(
                &paths(&home),
                Box::new(move |seen| {
                    if seen == point {
                        return Err(std::io::Error::from_raw_os_error(28));
                    }
                    Ok(())
                }),
            )
            .unwrap_err();
        // Then no successful report, originals unchanged, and explicit retry completes.
        assert_eq!(error.code, StoreErrorCode::Io);
        preserved(&home, &before);
        let resumed = source(&home).migrate(&paths(&home)).unwrap();
        assert_eq!(
            read_receipt(&paths(&home), &SessionId::parse("old").unwrap()).unwrap(),
            resumed.receipt
        );
        assert_eq!(view(&home).messages().len(), 3);
        println!("SYNC_FAILURE {point:?} no-ACK resumed {}", home.display());
    }
}

#[path = "../support/forked_copy.rs"]
mod forked_copy;
