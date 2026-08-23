//! Equivalence proof for `KeyIndex` + `eval_single_key` against the captured
//! sandbox workspace (`sandbox.json`, repo root): for every key and a battery
//! of query contexts, the indexed single-key result must equal what the full
//! `eval` scan produces for that key — under both merge strategies.

use std::time::Instant;

use serde_json::{Map, Value};
use superposition_core::{eval, eval_single_key, KeyIndex, MergeStrategy};
use superposition_types::Config;

fn load_workspace() -> Config {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../sandbox.json");
    let raw = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    serde_json::from_str(&raw).expect("sandbox.json does not parse as Config")
}

/// Collect `{"==": [{"var": name}, literal]}` pairs (either operand order)
/// from a condition, recursively. Builds query data guaranteed to match the
/// context the condition came from, for conjunction-of-equality conditions.
fn collect_equalities(value: &Value, out: &mut Map<String, Value>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(args)) = map.get("==") {
                if args.len() == 2 {
                    for (var_side, lit_side) in [(0, 1), (1, 0)] {
                        if let Some(Value::Object(var)) = args.get(var_side) {
                            if let Some(Value::String(name)) = var.get("var") {
                                out.insert(name.clone(), args[lit_side].clone());
                                return;
                            }
                        }
                    }
                }
            }
            for nested in map.values() {
                collect_equalities(nested, out);
            }
        }
        Value::Array(items) => {
            for nested in items {
                collect_equalities(nested, out);
            }
        }
        _ => {}
    }
}

fn query_for_context(config: &Config, position: usize) -> Map<String, Value> {
    let mut query = Map::new();
    let condition: &Map<String, Value> = &config.contexts[position].condition;
    for (dimension, value) in condition {
        match value {
            // sandbox conditions are plain {dimension: scalar} maps; the
            // condition itself is a query that matches this context
            Value::String(_) | Value::Bool(_) | Value::Number(_) => {
                query.insert(dimension.clone(), value.clone());
            }
            // operator-shaped values (jsonlogic style), if any: mine equalities
            other => collect_equalities(other, &mut query),
        }
    }
    query
}

#[test]
fn indexed_single_key_matches_full_eval_on_sandbox_workspace() {
    let config = load_workspace();
    let index = KeyIndex::build(&config.contexts, &config.overrides);

    // ---- index shape report ----------------------------------------------
    let mut list_lengths: Vec<usize> = index
        .keys()
        .map(|k| index.contexts_for(k).len())
        .collect();
    list_lengths.sort_unstable();
    println!(
        "workspace: {} contexts, {} override sets, {} indexed keys",
        config.contexts.len(),
        config.overrides.len(),
        index.len()
    );
    println!(
        "contexts-per-key: median {}, p90 {}, max {}",
        list_lengths[list_lengths.len() / 2],
        list_lengths[list_lengths.len() * 9 / 10],
        list_lengths.last().unwrap()
    );

    // ---- build the query battery -----------------------------------------
    let mut queries: Vec<(String, Map<String, Value>)> = vec![
        ("empty".into(), Map::new()),
        ("noise".into(), {
            let mut m = Map::new();
            m.insert("merchant_id".into(), Value::String("__no_such__".into()));
            m.insert("os".into(), Value::String("android".into()));
            m
        }),
    ];

    // every 97th context's own condition — guarantees real matches
    let mut skipped_without_equalities = 0usize;
    for position in (0..config.contexts.len()).step_by(97) {
        let query = query_for_context(&config, position);
        if query.is_empty() {
            skipped_without_equalities += 1;
            continue;
        }
        queries.push((format!("ctx#{position}"), query));
    }

    // for the busiest key, a query merging two of its contexts' conditions
    // (skipping var conflicts) — forces multi-context merges on one key
    if let Some(busiest) = index.keys().max_by_key(|k| index.contexts_for(k).len()) {
        let positions = index.contexts_for(busiest);
        if positions.len() >= 2 {
            let mut combined = query_for_context(&config, positions[0]);
            let second = query_for_context(&config, positions[positions.len() / 2]);
            for (k, v) in second {
                combined.entry(k).or_insert(v);
            }
            queries.push((format!("combined[{busiest}]"), combined));
        }
    }
    println!(
        "{} queries ({} sampled contexts had no extractable equalities)",
        queries.len(),
        skipped_without_equalities
    );

    // ---- keys under test --------------------------------------------------
    let mut keys: Vec<String> = index.keys().cloned().collect();
    let default_only: Vec<String> = config
        .default_configs
        .inner()
        .keys()
        .filter(|k| index.contexts_for(k).is_empty())
        .take(25)
        .cloned()
        .collect();
    keys.extend(default_only);
    keys.push("___definitely_missing___".into());

    // ---- equivalence ------------------------------------------------------
    let mut checks = 0usize;
    let mut matched_checks = 0usize;
    for (is_merge, strategy) in [(true, MergeStrategy::MERGE), (false, MergeStrategy::REPLACE)] {
        for (query_name, query) in &queries {
            let full = eval(
                config.default_configs.clone(),
                &config.contexts,
                &config.overrides,
                &config.dimensions,
                query.clone(),
                strategy.clone(),
                None,
                None,
            );
            for key in &keys {
                let indexed = eval_single_key(
                    &config.default_configs,
                    &config.contexts,
                    &config.overrides,
                    &config.dimensions,
                    &index,
                    key,
                    query.clone(),
                    strategy.clone(),
                );
                assert_eq!(
                    full.get(key.as_str()).cloned(),
                    indexed,
                    "divergence: key={key} query={query_name} strategy_is_merge={is_merge}"
                );
                checks += 1;
                if indexed.as_ref() != config.default_configs.inner().get(key.as_str()) {
                    matched_checks += 1;
                }
            }
        }
    }
    println!("equivalence checks passed: {checks}");
    println!("checks where an override actually applied: {matched_checks}");
    assert!(
        matched_checks > 0,
        "no query matched any context - the pruning path was never exercised"
    );

    // ---- timing (meaningful only under --release) -------------------------
    let hot_keys = [
        "should_call_pm_modular_service",
        "enable_extended_card_bin",
        "implicit_customer_update",
        "routing_result_source",
        "pt_mapping",
        "should_call_gsm",
    ];
    let (_, timing_query) = &queries[2.min(queries.len() - 1)];
    let iterations = 200u32;

    let started = Instant::now();
    for _ in 0..iterations {
        let _ = eval(
            config.default_configs.clone(),
            &config.contexts,
            &config.overrides,
            &config.dimensions,
            timing_query.clone(),
            MergeStrategy::MERGE,
            None,
            None,
        );
    }
    let full_scan = started.elapsed() / iterations;

    let started = Instant::now();
    for _ in 0..iterations {
        for key in &hot_keys {
            let _ = eval_single_key(
                &config.default_configs,
                &config.contexts,
                &config.overrides,
                &config.dimensions,
                &index,
                key,
                timing_query.clone(),
                MergeStrategy::MERGE,
            );
        }
    }
    let six_indexed = started.elapsed() / iterations;

    let started = Instant::now();
    for _ in 0..iterations {
        let _ = KeyIndex::build(&config.contexts, &config.overrides);
    }
    let build = started.elapsed() / iterations;

    println!("full eval (all keys, one scan): {full_scan:?}");
    println!("6 hot keys via index:           {six_indexed:?}");
    println!("index build (once per poll):    {build:?}");
    if cfg!(debug_assertions) {
        println!("note: debug build — rerun with --release for real timings");
    }
}
