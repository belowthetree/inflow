use super::*;

#[test]
fn windows_are_normalised_and_reject_unknown_values() {
    assert_eq!(normalize_windows(&[]).expect("defaults"), vec![7, 30, 90]);
    assert_eq!(normalize_windows(&[90, 7, 7]).expect("dedupe"), vec![7, 90]);
    assert!(normalize_windows(&[14]).is_err());
}

#[test]
fn identities_require_a_matching_canonical_subject_hash() {
    let encoded = canonical_subject_json(r#"[{"type": "category", "value": "contract"}]"#)
        .expect("canonical subject");
    let identity = DemandIdentity::new(
        "retrieve",
        "category",
        Some("contract"),
        r#"[{"type": "category", "value": "contract"}]"#,
        sha256_hex(&encoded),
    )
    .expect("identity");
    assert_eq!(identity.subject_json, encoded);
    assert!(
        DemandIdentity::new("retrieve", "category", None, "[]", "0".repeat(64).as_str()).is_err()
    );
    assert!(DemandIdentity::new("bogus", "category", None, "[]", sha256_hex("[]")).is_err());
}

#[test]
fn thresholds_ignore_decay_and_pin_state() {
    let settings = MemorySettings::default();
    let mut window = DemandWindowDto {
        window_days: 30,
        raw_event_count: 5,
        qualified_count: 5,
        active_days: 3,
        distinct_sessions: 3,
        retained_window_first: None,
        retained_window_last: None,
        previous_qualified_count: 0,
        delta: 5,
        decayed_score: 0.0,
        half_life_days: 30,
        window_start: format_utc_micros(Utc::now())
            .parse::<DateTime<Utc>>()
            .unwrap_or_else(|_| Utc::now()),
        window_end: Utc::now(),
        time_zone: "UTC".to_owned(),
        as_of: Utc::now(),
        observation_started_at: None,
        backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
        window_coverage: "full".to_owned(),
        algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
        event_watermark: 0,
        settings_hash: settings.settings_hash(),
        computed: true,
    };
    assert!(DemandProjector::thresholds_met(&window, &settings));
    window.decayed_score = 1_000.0;
    assert!(DemandProjector::thresholds_met(&window, &settings));
    window.distinct_sessions = 2;
    assert!(!DemandProjector::thresholds_met(&window, &settings));
}

#[test]
fn hmac_matches_rfc4231_case_one() {
    let key = [0x0b_u8; 20];
    assert_eq!(
        hmac_sha256_hex(&key, b"Hi There"),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
}
