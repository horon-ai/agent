use super::super::TitleChange;
use super::*;
use crate::session::Session;

#[tokio::test]
async fn initial_title_is_persisted_and_announced_once() -> Result<()> {
    let _guard = crate::storage::lock_test_env();
    let _home = SplitTestHome::new();
    let agent = new_split_test_agent().await;
    let id = agent.lock().await.session_id().to_string();
    let members = Arc::new(RwLock::new(HashMap::new()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    for (request_id, title) in [(1, "  Planning  "), (2, "Late suggestion")] {
        let change = TitleChange::Initial(title.into());
        handle_rename_session(request_id, change, &agent, &id, &members, &tx).await;
    }
    assert!(matches!(
        rx.try_recv()?,
        ServerEvent::SessionRenamed { session_id, title: Some(title), display_title }
            if session_id == id && title == "Planning" && display_title == "Planning"
    ));
    assert!(matches!(rx.try_recv()?, ServerEvent::Done { id: 1 }));
    assert!(matches!(rx.try_recv()?, ServerEvent::Done { id: 2 }));
    assert!(rx.try_recv().is_err());
    assert_eq!(Session::load(&id)?.custom_title.as_deref(), Some("Planning"));
    Ok(())
}

#[tokio::test]
async fn queued_initial_title_yields_to_a_manual_rename() -> Result<()> {
    let _guard = crate::storage::lock_test_env();
    let _home = SplitTestHome::new();
    let agent = new_split_test_agent().await;
    let mut locked = agent.lock().await;
    let id = locked.session_id().to_string();
    let members = Arc::new(RwLock::new(HashMap::new()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pending = handle_rename_session(7, TitleChange::Initial("Generated".into()), &agent, &id, &members, &tx);
    tokio::pin!(pending);
    tokio::select! {
        biased;
        () = &mut pending => panic!("title completed before the manual rename released the lock"),
        () = tokio::task::yield_now() => {}
    }
    locked.rename_session_title(Some("Manual".into()))?;
    drop(locked);
    pending.await;
    assert!(matches!(rx.try_recv()?, ServerEvent::Done { id: 7 }));
    assert!(rx.try_recv().is_err());
    assert_eq!(Session::load(&id)?.custom_title.as_deref(), Some("Manual"));
    Ok(())
}

#[tokio::test]
async fn initial_title_skips_saved_labels_children_and_inline_workers() -> Result<()> {
    let _guard = crate::storage::lock_test_env();
    let _home = SplitTestHome::new();
    let mut labelled = Session::create(None, None);
    labelled.mark_saved(Some("Bookmark".into()));
    labelled.rename_title(None);
    let child = Session::create(Some("parent".into()), Some("Child".into()));
    let worker = Session::create(None, Some("Worker".into()));
    for (session, inline, expected) in [
        (labelled, false, "Bookmark"),
        (child, false, "Child"),
        (worker, true, "Worker"),
    ] {
        let provider: Arc<dyn Provider> = Arc::new(MockProvider);
        let registry = Registry::new(provider.clone()).await;
        let id = session.id.clone();
        let mut agent = Agent::new_with_session(provider, registry, session, None);
        agent.set_inline_output_tap(inline);
        let agent = Arc::new(Mutex::new(agent));
        let members = Arc::new(RwLock::new(HashMap::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_rename_session(9, TitleChange::Initial("Generated".into()), &agent, &id, &members, &tx).await;
        assert!(matches!(rx.try_recv()?, ServerEvent::Done { id: 9 }));
        assert!(rx.try_recv().is_err());
        assert_eq!(agent.lock().await.session_display_title_or_name(), expected);
    }
    Ok(())
}
