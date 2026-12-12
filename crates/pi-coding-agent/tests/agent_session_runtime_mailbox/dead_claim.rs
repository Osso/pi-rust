use super::*;
use pi_coding_agent::core::session_control_db::{claim_runtime_mailbox_messages, register_runtime_mailbox_listener};

#[tokio::test(start_paused = true)]
async fn listener_recovers_dead_claims_using_receipts_on_inactive_branches() {
    const DB: &str = "PI_TEST_DEAD_CLAIM_DB";
    const SESSION: &str = "PI_TEST_DEAD_CLAIM_SESSION";
    if let Ok(db) = std::env::var(DB) {
        let recipient = RuntimeMailboxAddress {
            agent_id: None,
            session_id: std::env::var(SESSION).unwrap().into(),
        };
        register_runtime_mailbox_listener(&db, &recipient, std::process::id(), None, Default::default()).unwrap();
        let claims = claim_runtime_mailbox_messages(&db, &recipient, 2).unwrap();
        assert_eq!(claims.len(), 2);
        return;
    }

    let env = test_env(false).await;
    let accepted = enqueue_stored_message(&env, "accepted", "accepted", None);
    let retry = enqueue_stored_message(&env, "retry", "retry", None);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
        .env(DB, &env.control_db)
        .env(SESSION, session_id(&env).to_utf8_lossy())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let status = |id| {
        read_runtime_mailbox_message(&env.control_db, id)
            .unwrap()
            .map(|row| row.status)
    };
    assert_eq!(status(accepted), Some(RuntimeMailboxMessageStatus::Claimed));
    assert_eq!(status(retry), Some(RuntimeMailboxMessageStatus::Claimed));

    let receipt = mailbox_store_ref(&env, "accepted");
    {
        let mut manager = lock_session_manager(&env.session_manager);
        manager
            .append_custom_entry(
                &"runtime_mailbox_acceptance".into(),
                Some(json!({"mailboxStoreRefs":[receipt]})),
            )
            .unwrap();
        manager.reset_leaf();
        assert!(manager.get_branch(None).is_empty());
    }
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(status(accepted), None);
    assert_eq!(status(retry), Some(RuntimeMailboxMessageStatus::Pending));
    env.session.dispose();
}
