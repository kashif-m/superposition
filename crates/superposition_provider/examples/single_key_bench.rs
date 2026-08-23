//! End-to-end latency comparison through the real provider against a real
//! workspace served over HTTP (see leak-repro/stub-server.py):
//!
//!   CONFIG_FILE=~/codes/superposition/sandbox.json python3 stub-server.py 8088 &
//!   cargo run --release -p superposition_provider --example single_key_bench

use std::time::Instant;

use open_feature::EvaluationContext;
use superposition_provider::{
    data_source::http::HttpDataSource, AllFeatureProvider, AuthMethod,
    LocalResolutionProvider, PollingStrategy, RefreshStrategy, SuperpositionOptions,
};

const HOT_KEYS: [&str; 6] = [
    "should_call_pm_modular_service",
    "enable_extended_card_bin",
    "implicit_customer_update",
    "routing_result_source",
    "pt_mapping",
    "should_call_gsm",
];

#[tokio::main]
async fn main() {
    let endpoint = std::env::var("SUPERPOSITION_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:8088".into());
    let source = HttpDataSource::new(SuperpositionOptions::new(
        endpoint,
        AuthMethod::Token("stub".into()),
        "stub".into(),
        "stub".into(),
    ));
    let provider = LocalResolutionProvider::new(
        Box::new(source),
        None,
        RefreshStrategy::Polling(PollingStrategy::new(3_600_000).with_timeout(10_000)),
    );
    provider.init(EvaluationContext::default()).await.unwrap();

    let ctx = EvaluationContext::default()
        .with_custom_field("merchant_id", "merchant_loadtest_modular_1787122462671_fcf068dc")
        .with_custom_field("connector", "stripe");

    let iterations = 500u32;

    // OLD per-read cost: resolve_typed used to do exactly this per flag read
    let started = Instant::now();
    for _ in 0..iterations {
        let _ = provider.resolve_all_features(ctx.clone()).await.unwrap();
    }
    let bulk = started.elapsed() / iterations;

    // NEW per-read cost: the indexed single-key path
    let started = Instant::now();
    for _ in 0..iterations {
        for key in HOT_KEYS {
            let _ = provider.resolve_single_feature(ctx.clone(), key).await.unwrap();
        }
    }
    let six_singles = started.elapsed() / iterations;

    println!("workspace-backed provider, {iterations} iterations:");
    println!("  old resolve_typed cost (one bulk resolve): {bulk:?} per read");
    println!("  new indexed path, 6 hot keys total:        {six_singles:?}");
    println!("  per single-key read:                       {:?}", six_singles / 6);
    println!(
        "  hyperswitch payment_confirm (7 reads): {:?} -> {:?}",
        bulk * 7,
        (six_singles / 6) * 7
    );
    provider.close_provider().await.unwrap();
}
