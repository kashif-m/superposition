//! Provider-level proof that the indexed single-key path is observationally
//! identical to the bulk path, through the real `LocalResolutionProvider` —
//! including context merge, LOCAL_COHORT dimension evaluation (the
//! `customers` dimension in the fixture derives from `name`), and the
//! `resolve_typed` wiring the OpenFeature accessors use.

use open_feature::EvaluationContext;
use serde_json::Value;
use superposition_provider::{
    data_source::file::FileDataSource, AllFeatureProvider, LocalResolutionProvider,
    PollingStrategy, RefreshStrategy,
};

async fn provider() -> LocalResolutionProvider {
    let source = FileDataSource::new(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/config.toml").into(),
    )
    .unwrap();
    let provider = LocalResolutionProvider::new(
        Box::new(source),
        None,
        // long interval: the init fetch populates the cache; no refresh races
        RefreshStrategy::Polling(PollingStrategy::new(3_600_000).with_timeout(10_000)),
    );
    provider.init(EvaluationContext::default()).await.unwrap();
    provider
}

#[tokio::test]
async fn single_key_matches_bulk_resolution_through_the_provider() {
    let provider = provider().await;

    let contexts: Vec<(&str, EvaluationContext)> = vec![
        ("empty", EvaluationContext::default()),
        (
            // LOCAL_COHORT: name=Angit puts `customers` in the gold cohort
            "cohort-gold",
            EvaluationContext::default().with_custom_field("name", "Angit"),
        ),
        (
            "cohort-platinum",
            EvaluationContext::default().with_custom_field("name", "Agush"),
        ),
        (
            "with-city-and-key",
            EvaluationContext::default()
                .with_targeting_key("user-1")
                .with_custom_field("city", "Bangalore")
                .with_custom_field("name", "Sauyav"),
        ),
        (
            "unmatched",
            EvaluationContext::default().with_custom_field("name", "nobody"),
        ),
    ];

    let mut checks = 0usize;
    let mut override_hits = 0usize;
    for (label, ctx) in &contexts {
        let full = provider.resolve_all_features(ctx.clone()).await.unwrap();

        let mut keys: Vec<String> = full.keys().cloned().collect();
        keys.push("___missing___".into());

        for key in &keys {
            let single = provider
                .resolve_single_feature(ctx.clone(), key)
                .await
                .unwrap();
            assert_eq!(
                full.get(key.as_str()).cloned(),
                single,
                "divergence: key={key} context={label}"
            );
            checks += 1;
        }
        if full.get("price") != Some(&Value::from(10000)) {
            override_hits += 1; // a context override beat the default
        }
    }
    assert!(override_hits > 0, "no context ever overrode a default");
    println!("checks={checks} contexts-with-overrides={override_hits}");
}

#[tokio::test]
async fn typed_accessors_ride_the_indexed_path() {
    let provider = provider().await;

    // platinum cohort overrides price to 5000; resolve_int goes through
    // resolve_typed -> resolve_single_feature -> the key index
    let ctx = EvaluationContext::default().with_custom_field("name", "Agush");
    let price = provider.resolve_int("price", ctx).await.unwrap();
    assert_eq!(price.value, 5000);

    let default_price = provider
        .resolve_int("price", EvaluationContext::default())
        .await
        .unwrap();
    assert_eq!(default_price.value, 10000);

    let missing = provider
        .resolve_int("___missing___", EvaluationContext::default())
        .await;
    assert!(missing.is_err(), "missing key must stay FlagNotFound");
}
