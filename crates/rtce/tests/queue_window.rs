//! `SimDefaults::queue_window`: a higher-priority rule ready within the
//! window holds the rotation instead of letting a lower one start. Every
//! pin is hand-derived from the schedule in its comment, and each comes
//! with a contrast run that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg`, `dmg = 100`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

fn try_compile(simdef: &str, rotation: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).map_err(|e| e.to_string())?;
    let rotation: Rotation = serde_json::from_str(rotation).map_err(|e| e.to_string())?;
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    Ok((plan, sp))
}

/// The report and every cast start as `(time, action)`.
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<(f64, String)>) {
    run_in(simdef, rotation, seconds, sim::Mode::Expected)
}

/// [`run`] in a given mode.
fn run_in(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    mode: sim::Mode,
) -> (sim::SimReport, Vec<(f64, String)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let report = sim::run_with_events(&plan, &sp, &build, &scenario, mode, 0, |e: SimEvent<'_>| {
        if let SimEventKind::CastStarted { action, .. } = e.kind {
            starts.push((e.time, action.to_string()));
        }
    })
    .unwrap();
    let plain = sim::run(&plan, &sp, &build, &scenario, mode).unwrap();
    assert_eq!(plain.total.total_damage, report.total.total_damage);
    (report, starts)
}

fn times(starts: &[(f64, String)], action: &str) -> Vec<f64> {
    starts
        .iter()
        .filter(|(_, a)| a == action)
        .map(|(t, _)| *t)
        .collect()
}

fn with_defaults(simdef: &str, defaults: &str) -> String {
    simdef.replacen("{", &format!(r#"{{ "defaults": {{ {defaults} }},"#), 1)
}

const ZAP_RULES: &str = r#"{ "rules": [ { "action": "zap" }, { "action": "bolt" } ] }"#;

/// `zap` (instant, 2.25s cooldown) over `bolt` (1s cast), 4s.
const COOLDOWN: &str = r#"{ "actions": {
        "zap": { "cast_time": "0", "cooldown": 2.25, "damage": {} },
        "bolt": { "cast_time": "1", "damage": {} } },
      "damage_objective": "hit" }"#;

/// t0 zap (ready 2.25), bolt 0→1, 1→2. At 2.0 zap is 0.25s away:
/// - `queue_window: 0.25` (the bound is inclusive): wait → zap 2.25,
///   bolt 2.25→3.25, 3.25→4.25 (past the horizon: not counted).
/// - `0.24`, and absent: bolt 2→3, zap 3.0, bolt 3→4.
#[test]
fn a_cooldown_ready_within_the_window_holds_the_lower_rule() {
    let (q, queued) = run(
        &with_defaults(COOLDOWN, r#""queue_window": 0.25"#),
        ZAP_RULES,
        4.0,
    );
    assert_eq!(times(&queued, "zap"), [0.0, 2.25]);
    assert_eq!(times(&queued, "bolt"), [0.0, 1.0, 2.25, 3.25]);
    assert_eq!(q.total.total_damage, 500.0);

    let (_, narrow) = run(
        &with_defaults(COOLDOWN, r#""queue_window": 0.24"#),
        ZAP_RULES,
        4.0,
    );
    let (p, plain) = run(COOLDOWN, ZAP_RULES, 4.0);
    for starts in [&narrow, &plain] {
        assert_eq!(times(starts, "zap"), [0.0, 3.0]);
        assert_eq!(times(starts, "bolt"), [0.0, 1.0, 2.0, 3.0]);
    }
    assert_eq!(p.total.total_damage, 600.0);
}

/// `zap` costs 1 `charge` (max 1, 0.4/s: 2.5s to refill) over `bolt`
/// (1s cast), 4s. t0 zap (charge 0), bolts at 0, 1; at 2.0 the charge is
/// 0.8, payable at 2.5 — 0.5s away.
/// - `queue_window: 0.5`: wait → zap 2.5, bolt 2.5→3.5, 3.5→4.5.
/// - absent: bolt 2→3, zap 3.0, bolt 3→4.
#[test]
fn a_cost_regenerating_within_the_window_queues_too() {
    let def = r#"{ "actions": {
            "zap": { "cast_time": "0", "cost": { "charge": 1 }, "damage": {} },
            "bolt": { "cast_time": "1", "damage": {} } },
          "resources": { "charge": { "max": "1", "regen_per_sec": "0.4" } },
          "damage_objective": "hit" }"#;
    let (_, queued) = run(
        &with_defaults(def, r#""queue_window": 0.5"#),
        ZAP_RULES,
        4.0,
    );
    assert_eq!(times(&queued, "zap"), [0.0, 2.5]);
    assert_eq!(times(&queued, "bolt"), [0.0, 1.0, 2.5, 3.5]);
    let (_, plain) = run(def, ZAP_RULES, 4.0);
    assert_eq!(times(&plain, "zap"), [0.0, 3.0]);
    assert_eq!(times(&plain, "bolt"), [0.0, 1.0, 2.0, 3.0]);
}

/// `queue_window_payable_only`: only a cooldown queues. The schedule of
/// [`a_cost_regenerating_within_the_window_queues_too`] is then the one
/// without a window: at 2.0 the charge is short, so bolt 2→3 and zap 3.0.
/// [`COOLDOWN`] queues as before, zap 2.25. With both, `zap` on a 2.25s
/// cooldown costing 1 of a charge that holds 2 (0.4/s) is payable at 2.0
/// (2 - 1 + 0.8, capped: queued, 2.25); holding 1, it is at 0.8 there, so
/// it is skipped though the cooldown is 0.25s away, and is cast at 3.0.
#[test]
fn a_payable_only_window_leaves_costs_out() {
    let window = r#""queue_window": 0.5, "queue_window_payable_only": true"#;
    let def = |max: u32, cooldown: &str| {
        with_defaults(
            &format!(
                r#"{{ "actions": {{
            "zap": {{ "cast_time": "0", "cost": {{ "charge": 1 }}, "damage": {{}}{cooldown} }},
            "bolt": {{ "cast_time": "1", "damage": {{}} }} }},
          "resources": {{ "charge": {{ "max": "{max}", "regen_per_sec": "0.4" }} }},
          "damage_objective": "hit" }}"#
            ),
            window,
        )
    };
    let cd = r#", "cooldown": 2.25"#;
    for (def, zap, bolt) in [
        (def(1, ""), [0.0, 3.0], [0.0, 1.0, 2.0, 3.0]),
        (
            with_defaults(COOLDOWN, window),
            [0.0, 2.25],
            [0.0, 1.0, 2.25, 3.25],
        ),
        (def(2, cd), [0.0, 2.25], [0.0, 1.0, 2.25, 3.25]),
        (def(1, cd), [0.0, 3.0], [0.0, 1.0, 2.0, 3.0]),
    ] {
        let (_, starts) = run(&def, ZAP_RULES, 4.0);
        assert_eq!(times(&starts, "zap"), zap, "{def}");
        assert_eq!(times(&starts, "bolt"), bolt, "{def}");
    }
    let alone = with_defaults(COOLDOWN, r#""queue_window_payable_only": true"#);
    let e = try_compile(&alone, ZAP_RULES).err().unwrap();
    assert!(
        e.contains("`defaults.queue_window`, which is not set"),
        "{e}"
    );
}

/// `jab` (instant, on a 1.5s GCD) over `zap` (instant, off the GCD,
/// 0.5s cooldown), `queue_window: 1`, 1.5s. t0 jab arms the lock to 1.5;
/// zap at 0. The lock alone never queues, so at 0.5 zap is cast again
/// though jab is 1s away (inside the window), and at 1.0 again.
/// Contrast: no GCD, jab on a 1s COOLDOWN instead: right after jab at 0
/// its cooldown is 1s away (inside the window), so it queues and holds
/// zap at 0, at 0.5 (zap's own ready instant), and again after jab at 1.0.
#[test]
fn the_gcd_lock_alone_never_queues() {
    let def = r#"{ "defaults": { "gcd": 1.5, "queue_window": 1 }, "actions": {
            "jab": { "cast_time": "0", "damage": {} },
            "zap": { "cast_time": "0", "gcd": 0, "cooldown": 0.5, "damage": {} } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "jab" }, { "action": "zap" } ] }"#;
    let (_, locked) = run(def, rot, 1.5);
    assert_eq!(times(&locked, "jab"), [0.0]);
    assert_eq!(times(&locked, "zap"), [0.0, 0.5, 1.0]);

    let cd = r#"{ "defaults": { "queue_window": 1 }, "actions": {
            "jab": { "cast_time": "0", "cooldown": 1, "damage": {} },
            "zap": { "cast_time": "0", "cooldown": 0.5, "damage": {} } },
          "damage_objective": "hit" }"#;
    let (_, cooled) = run(cd, rot, 1.5);
    assert_eq!(times(&cooled, "jab"), [0.0, 1.0]);
    assert_eq!(times(&cooled, "zap"), Vec::<f64>::new());
}

/// A gain at the decision instant itself makes the rule payable now, so
/// nothing queues: `zap` costs 1 `charge` (0.4/s), and
/// `bolt` (1s cast) gains 0.1 charge at completion. t0 zap; bolt 0→1
/// (+0.1 at 1: charge 0.5, payable at 2.25 — 1.25s away, not queued);
/// bolt 1→2 (+0.1 at 2: 0.5 + 0.4 + 0.1 = 1.0) → zap at 2.0, no wait. Contrast without the gain: at 2.0 the charge is
/// 0.8, 0.5s away → queued (`0.5` window) → zap 2.5.
#[test]
fn a_gain_at_the_decision_makes_queueing_moot() {
    let def = |gain: &str| {
        format!(
            r#"{{ "defaults": {{ "queue_window": 0.5 }}, "actions": {{
            "zap": {{ "cast_time": "0", "cost": {{ "charge": 1 }}, "damage": {{}} }},
            "bolt": {{ "cast_time": "1", "damage": {{}}{gain} }} }},
          "resources": {{ "charge": {{ "max": "1", "regen_per_sec": "0.4" }} }},
          "damage_objective": "hit" }}"#
        )
    };
    let (_, gained) = run(&def(r#", "gain": { "charge": "0.1" }"#), ZAP_RULES, 3.0);
    assert_eq!(times(&gained, "zap"), [0.0, 2.0]);
    let (_, plain) = run(&def(""), ZAP_RULES, 3.0);
    assert_eq!(times(&plain, "zap"), [0.0, 2.5]);
}

/// A queued rule fires the moment it becomes ready, BEFORE the predicted
/// time, when a gain lands during the wait. `zap` costs 1 `charge`
/// (0.4/s); `bolt` (1s cast, 0.2s travel; Monte Carlo, where travel
/// runs) free-casts `refill` (+0.1 charge) at its impact. t0 zap (charge
/// 0); bolt 0→1; at 1.0 the charge is 0.4 (payable 1.5s away) → bolt
/// 1→2; impact 1.2 (+0.1); at 2.0 the charge is 0.9, payable at 2.25 —
/// 0.25s away → queued (`0.5` window); impact 2.2 (+0.1: 0.98 + 0.1,
/// capped at 1) → zap at 2.2, not 2.25. Contrast without the window: at
/// 2.0 bolt 2→3, so zap would wait for 3.0 — the horizon, where nothing
/// starts.
#[test]
fn a_gain_during_the_wait_releases_the_queued_rule_early() {
    let def = |defaults: &str| {
        format!(
            r#"{{ "defaults": {{ {defaults} }}, "actions": {{
            "zap": {{ "cast_time": "0", "cost": {{ "charge": 1 }}, "damage": {{}} }},
            "bolt": {{ "cast_time": "1", "travel": 0.2, "damage": {{}} }},
            "refill": {{ "cast_time": "0", "gain": {{ "charge": "0.1" }} }} }},
          "procs": {{ "refill_at_impact": {{ "trigger": "on_hit", "chance": "1",
              "actions": ["bolt"], "effects": [ {{ "cast_action": "refill" }} ] }} }},
          "resources": {{ "charge": {{ "max": "1", "regen_per_sec": "0.4" }} }},
          "damage_objective": "hit" }}"#
        )
    };
    let mc = sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 7,
    };
    let (_, queued) = run_in(&def(r#""queue_window": 0.5"#), ZAP_RULES, 3.0, mc);
    let zap = times(&queued, "zap");
    assert_eq!(zap.len(), 2);
    assert_eq!(zap[0], 0.0);
    assert!((zap[1] - 2.2).abs() < 1e-9, "{zap:?}");
    let (_, plain) = run_in(&def(""), ZAP_RULES, 3.0, mc);
    assert_eq!(times(&plain, "zap"), [0.0]);
    assert_eq!(times(&plain, "bolt"), [0.0, 1.0, 2.0]);
}

#[test]
fn a_bad_window_fails_closed() {
    for bad in ["0", "-1"] {
        let def = with_defaults(COOLDOWN, &format!(r#""queue_window": {bad}"#));
        let err = try_compile(&def, ZAP_RULES).expect_err("must fail");
        assert!(err.contains("queue_window"), "{bad}: {err}");
    }
}
