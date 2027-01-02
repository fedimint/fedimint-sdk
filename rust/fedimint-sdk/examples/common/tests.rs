use super::*;

#[test]
fn restore_refuses_a_joined_federation_but_ordinary_reopen_is_allowed() {
    let error = require_recovery_record(true, false).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("in-place Restore is not supported"));
    assert!(require_recovery_record(false, false).is_ok());
    assert!(require_recovery_record(true, true).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_restore_on_an_existing_seed_defers_new_persistent_intent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let words = Mnemonic::generate().unwrap();
    let sdk = Sdk::builder()
        .storage(Storage::at(path).unwrap())
        .mnemonic(words.clone())
        .build()
        .await
        .unwrap();
    sdk.shutdown().await.unwrap();
    let restore = build_with_setup(path, Ok("restore".into()), || Ok(words.clone()))
        .await
        .unwrap();
    assert!(restore.should_restore().unwrap());
    assert!(!restore_marker(path).exists());
    restore.shutdown().await.unwrap();
    let ordinary = build_with_setup(path, Err(std::env::VarError::NotPresent), || {
        panic!("no prompt")
    })
    .await
    .unwrap();
    assert!(!ordinary.should_restore().unwrap());
    ordinary.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_intent_survives_saving_words_before_an_invite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let words = Mnemonic::generate().unwrap();
    let restoring = build_with_setup(path, Ok("restore".into()), || Ok(words))
        .await
        .unwrap();
    assert!(restoring.sdk.has_mnemonic());
    assert!(
        restore_marker(path).exists(),
        "new seed Restore must retain intent before an invite"
    );
    restoring.shutdown().await.unwrap();
    let reopened = build(path).await.unwrap();
    assert!(
        reopened.should_restore().unwrap(),
        "restart must recover rather than join"
    );
    assert!(reopened.open("invalid-invite").await.is_err());
    reopened.shutdown().await.unwrap();
    assert!(
        build_with_setup(path, Ok("restore".into()), || panic!(
            "resumed Restore must not prompt"
        ))
        .await
        .unwrap()
        .should_restore()
        .unwrap()
    );
}
#[tokio::test(flavor = "multi_thread")]
async fn create_after_abandoned_restore_clears_the_marker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    // Model a failed Restore: its intent is durable but no seed was saved.
    let sdk = Sdk::builder()
        .storage(Storage::at(path).unwrap())
        .build()
        .await
        .unwrap();
    remember_restore(path).unwrap();
    sdk.shutdown().await.unwrap();
    let created = build_with_setup(path, Ok("create".into()), || {
        panic!("Create must not prompt for words")
    })
    .await
    .unwrap();
    assert!(created.sdk.has_mnemonic());
    assert!(!created.should_restore().unwrap());
    assert!(!restore_marker(path).try_exists().unwrap());
    created.shutdown().await.unwrap();
    let reopened = build_with_setup(path, Err(std::env::VarError::NotPresent), || {
        panic!("reopen must not prompt")
    })
    .await
    .unwrap();
    assert!(!reopened.should_restore().unwrap());
}
