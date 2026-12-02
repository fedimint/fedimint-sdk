use super::*;
use serde_json::json;

#[test]
fn apply_consensus_bytes_maps_types_and_prioritizes_consensus() {
    let mut config = BTreeMap::new();
    config.insert("only_config".to_owned(), "c1".to_owned());
    config.insert("overlap".to_owned(), "c2".to_owned());
    config.insert("null_overlap".to_owned(), "c3".to_owned());

    let payload = json!({
        "overlap": "m1",
        "only_consensus": "m2",
        "num": 42,
        "bool": true,
        "null": null,
        "null_overlap": null,
        "obj": {"a": 1},
        "arr": [1, 2]
    })
    .to_string();

    let merged = apply_consensus_bytes(&config, payload.as_bytes());

    assert_eq!(merged.len(), 7);
    assert_eq!(merged.get("only_config"), Some(&"c1".to_owned()));
    assert_eq!(merged.get("overlap"), Some(&"m1".to_owned())); // consensus wins
    assert_eq!(merged.get("only_consensus"), Some(&"m2".to_owned()));
    assert_eq!(merged.get("num"), Some(&"42".to_owned()));
    assert_eq!(merged.get("bool"), Some(&"true".to_owned()));
    assert_eq!(merged.get("null"), Some(&"null".to_owned()));
    assert_eq!(merged.get("null_overlap"), Some(&"null".to_owned()));
    assert!(!merged.contains_key("obj"));
    assert!(!merged.contains_key("arr"));
}

#[test]
fn apply_consensus_bytes_handles_invalid_utf8_by_returning_config() {
    let mut config = BTreeMap::new();
    config.insert("c1".to_owned(), "v1".to_owned());

    let invalid_utf8 = vec![0xff, 0xff, 0xff];
    let merged = apply_consensus_bytes(&config, &invalid_utf8);
    assert_eq!(merged, config);
}

#[test]
fn apply_consensus_bytes_handles_non_json_by_returning_config() {
    let mut config = BTreeMap::new();
    config.insert("c1".to_owned(), "v1".to_owned());

    let invalid_json = b"not valid json";
    let merged = apply_consensus_bytes(&config, invalid_json);
    assert_eq!(merged, config);
}

#[test]
fn apply_consensus_bytes_handles_non_object_json_by_returning_config() {
    let mut config = BTreeMap::new();
    config.insert("c1".to_owned(), "v1".to_owned());

    for payload in [
        b"[]".as_slice(),
        b"\"string\"".as_slice(),
        b"123".as_slice(),
        b"true".as_slice(),
        b"null".as_slice(),
    ] {
        let merged = apply_consensus_bytes(&config, payload);
        assert_eq!(merged, config);
    }
}

#[test]
fn apply_consensus_bytes_preserves_config_when_key_skipped() {
    let mut config = BTreeMap::new();
    config.insert("server".to_owned(), "https://example.com".to_owned());

    // Nested object violates Rule 4 and should be skipped under Rule 5.
    let payload = br#"{"server": {"host": "example.com"}}"#;

    let merged = apply_consensus_bytes(&config, payload);

    assert_eq!(
        merged.get("server"),
        Some(&"https://example.com".to_owned())
    );
}

fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn object(value: serde_json::Value) -> JsonObject {
    let serde_json::Value::Object(map) = value else {
        panic!("not a JSON object: {value}");
    };
    map
}

#[test]
fn merge_sources_prefers_consensus_then_override_then_config() {
    let config = map(&[
        ("only_config", "c"),
        ("config_and_override", "c"),
        ("config_and_consensus", "c"),
        ("all_three", "c"),
    ]);
    let overrides = object(json!({
        "only_override": "o",
        "config_and_override": "o",
        "override_and_consensus": "o",
        "all_three": "o",
    }));
    let consensus = json!({
        "only_consensus": "m",
        "config_and_consensus": "m",
        "override_and_consensus": "m",
        "all_three": "m",
    })
    .to_string();

    let merged = merge_sources(config, Some(overrides), Some(consensus.as_bytes()));

    assert_eq!(
        merged,
        map(&[
            ("only_config", "c"),
            ("only_override", "o"),
            ("only_consensus", "m"),
            ("config_and_override", "o"),
            ("config_and_consensus", "m"),
            ("override_and_consensus", "m"),
            ("all_three", "m"),
        ])
    );
}

#[test]
fn merge_sources_without_override_or_consensus_is_config() {
    let config = map(&[("name", "c")]);
    assert_eq!(merge_sources(config.clone(), None, None), config);
}

#[test]
fn merge_sources_skipped_consensus_key_falls_back_to_override() {
    let config = map(&[("welcome", "c")]);
    let overrides = object(json!({"welcome": "o"}));
    let consensus = br#"{"welcome": {"text": "m"}}"#;

    let merged = merge_sources(config, Some(overrides), Some(consensus.as_slice()));

    assert_eq!(merged.get("welcome"), Some(&"o".to_owned()));
}

#[test]
fn merge_sources_unreadable_consensus_leaves_override_over_config() {
    let config = map(&[("welcome", "c")]);
    let overrides = object(json!({"welcome": "o"}));

    let merged = merge_sources(config, Some(overrides), Some(b"not json".as_slice()));

    assert_eq!(merged, map(&[("welcome", "o")]));
}

#[test]
fn merge_sources_projects_the_cached_override_over_config() {
    // fedimint-client caches the configuration with the override document laid over it:
    // configuration entries as strings, override entries replacing them with any JSON value.
    let config = map(&[("same", "v"), ("changed", "c"), ("nested", "c")]);
    let cached = object(json!({
        "same": "v",
        "changed": "o",
        "nested": {"a": [1, 2]},
        "added": 42,
        "flag": true,
        "none": null,
    }));

    let merged = merge_sources(config, Some(cached), None);

    assert_eq!(
        merged,
        map(&[
            ("same", "v"),
            ("changed", "o"),
            // Skipped under rule 4, so configuration stands under rule 5.
            ("nested", "c"),
            ("added", "42"),
            ("flag", "true"),
            ("none", "null"),
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn public_api_get_and_all_return_federation_closed_error() {
    use crate::FederationStatus;
    use crate::db::{FederationRecord, StoredCapabilities, StoredNetwork, StoredStatus};
    use crate::federation::FederationInner;
    use fedimint_core::PeerId;
    use fedimint_core::config::FederationId;
    use fedimint_core::util::SafeUrl;
    use std::sync::{Arc, Weak};

    let id = FederationId::dummy();
    let capabilities = StoredCapabilities {
        ecash: true,
        lightning: true,
        onchain: true,
    };
    let record = FederationRecord {
        invite: fedimint_core::invite_code::InviteCode::new(
            SafeUrl::parse("wss://guardian.example:5000").expect("a valid url"),
            PeerId::from(0),
            id,
            None,
        ),
        network: StoredNetwork::Regtest,
        status: StoredStatus::Closed,
        capabilities,
        generation: Some(1),
        name: Some("Test Federation".to_owned()),
    };

    let root = crate::db::in_memory_root();
    let mut initial_config_meta = BTreeMap::new();
    initial_config_meta.insert("name".to_owned(), "Config Name".to_owned());
    let federation_inner = Arc::new(FederationInner::new(
        id,
        Weak::new(),
        root.with_prefix(crate::db::federation_prefix(&id).to_vec()),
        record,
        initial_config_meta.clone(),
        FederationStatus::Closed,
        None,
    ));

    let meta = Meta::new(federation_inner);

    // config_metadata remains synchronous and infallible even if the federation is closed
    assert_eq!(meta.config_metadata(), initial_config_meta);

    // consensus_metadata, get, and all return FederationClosed error
    let consensus_err = meta.consensus_metadata().await.expect_err("should fail");
    assert_eq!(consensus_err.code, ErrorCode::FederationClosed);

    let get_err = meta.get("any_key").await.expect_err("should fail");
    assert_eq!(get_err.code, ErrorCode::FederationClosed);

    let all_err = meta.all().await.expect_err("should fail");
    assert_eq!(all_err.code, ErrorCode::FederationClosed);
}

#[test]
fn test_numeric_projection_preserves_large_integers() {
    let config = BTreeMap::new();
    // 18446744073709551617 is u64::MAX + 2, triggering f64 parsing without arbitrary_precision
    let json = r#"{"n":18446744073709551617}"#;
    let projected = apply_consensus_bytes(&config, json.as_bytes());
    assert_eq!(projected.get("n").unwrap(), "18446744073709551617");
}
