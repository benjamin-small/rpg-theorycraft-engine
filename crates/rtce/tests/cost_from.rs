//! `ActionDef::cost_from`: when a cast pays its `cost`. The default,
//! `start`, pays at cast start (as before); `landing` checks the cost at
//! start but pays it when the cast lands, so a charge spent by a cast
//! starts recharging only then (SimulationCraft consumes a cast's
//! charges and resources on execute: Shadow's Mind Blast). Every pin is
//! hand-derived from the schedule in its comment, with a contrast run
//! that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg` with `dmg = 100`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, ResourceChange, SimEvent, SimEventKind};
use rtce::simdef::SimDef;

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

fn try_compile(simdef: &str, rules: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).map_err(|e| e.to_string())?;
    let rotation = serde_json::from_str(&format!(r#"{{ "rules": [ {rules} ] }}"#)).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    Ok((plan, sp))
}

fn modes() -> [sim::Mode; 2] {
    [
        sim::Mode::Expected,
        sim::Mode::MonteCarlo {
            iterations: 1,
            seed: 7,
        },
    ]
}

/// `blast`'s cast starts, and every `Cost` change to `pool` as
/// `(time, amount left)`.
fn run(simdef: &str, rules: &str, seconds: f64, mode: sim::Mode) -> (Vec<f64>, Vec<(f64, f64)>) {
    let (plan, sp) = try_compile(simdef, rules).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let mut costs = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action: "blast", ..
            } => starts.push(e.time),
            SimEventKind::ResourceChanged {
                resource: "pool",
                change: ResourceChange::Cost,
                amount,
                ..
            } => costs.push((e.time, (amount * 1e9).round() / 1e9)),
            _ => {}
        },
    )
    .unwrap();
    (starts, costs)
}

/// `pool`: one charge recharging at 1/8 per second. `blast`: a 2 s cast
/// costing the charge, paid from `from` (or the default when `None`).
/// `filler`: a 1 s cast. No GCD.
fn charges(from: Option<&str>) -> String {
    let from = from.map_or(String::new(), |f| format!(r#""cost_from": "{f}","#));
    format!(
        r#"{{ "defaults": {{ "gcd": 0 }},
             "resources": {{ "pool": {{ "max": "1", "regen_per_sec": "0.125" }} }},
             "actions": {{
               "blast": {{ "cast_time": "2", "cost": {{ "pool": 1 }}, {from} "damage": {{ "stats": {{}} }} }},
               "filler": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
             "damage_objective": "hit" }}"#
    )
}

const BLAST_FILLER: &str = r#"{ "action": "blast" }, { "action": "filler" }"#;

/// Paid at the landing, the charge recharges from there. `blast` 0 → 2
/// pays (0 left), the charge is back at 10: `blast` 10 → 12 pays, back
/// at 20: `blast` 20. Paid at the start (the default, and `start`
/// spelled out): it pays at 0, is back at 8: 8, 16.
#[test]
fn a_cost_paid_at_landing_recharges_from_there() {
    for mode in modes() {
        let (starts, costs) = run(&charges(Some("landing")), BLAST_FILLER, 21.0, mode);
        assert_eq!(starts, [0.0, 10.0, 20.0]);
        assert_eq!(costs, [(2.0, 0.0), (12.0, 0.0)]);
        for def in [charges(None), charges(Some("start"))] {
            let (starts, costs) = run(&def, BLAST_FILLER, 21.0, mode);
            assert_eq!(starts, [0.0, 8.0, 16.0]);
            assert_eq!(costs, [(0.0, 0.0), (8.0, 0.0), (16.0, 0.0)]);
        }
    }
}

/// A cast cut before it lands pays nothing. `go` (instant) applies
/// `form` for 1 s, whose expiry interrupts the cast in flight. `blast`
/// begins at 0, is cut at 1 having paid nothing, begins again at 1 (the
/// charge is still there) and pays at its 3 landing. Paid at the start,
/// the cut cast's charge is gone: the next `blast` waits for 8.
#[test]
fn a_cut_cast_pays_nothing() {
    let cut = |from: &str| {
        charges(Some(from))
            .replace(
                r#""filler": {"#,
                r#""go": { "cast_time": "0", "cooldown": 100, "apply_buff": ["form"] },
               "stop": { "cast_time": "0", "effects": [ { "interrupt_cast": {} } ] },
               "filler": {"#,
            )
            .replace(
                r#""damage_objective""#,
                r#""buffs": { "form": { "duration": 1, "expire_action": "stop" } },
             "damage_objective""#,
            )
    };
    let rules = r#"{ "action": "go" }, { "action": "blast" }, { "action": "filler" }"#;
    let (starts, costs) = run(&cut("landing"), rules, 9.0, sim::Mode::Expected);
    assert_eq!(starts, [0.0, 1.0]);
    assert_eq!(costs, [(3.0, 0.0)]);
    let (starts, costs) = run(&cut("start"), rules, 9.0, sim::Mode::Expected);
    assert_eq!(starts, [0.0, 8.0]);
    assert_eq!(costs, [(0.0, 0.0), (8.0, 0.0)]);
}

/// A pool drained during the cast gives the landing what it has: it
/// never goes below empty. `pool` 100, no regen; `blast` (2 s) costs 60
/// at its landing; `go` (instant) summons a paid `pet` whose first tick,
/// at 1, costs 60. `blast` begins at 0 (100 covers it); the pet pays at
/// 1 (40 left); the landing at 2 takes the 40 (0 left). Paid at the
/// start: `blast` pays at 0 (40 left) and the pet never can.
#[test]
fn a_drained_pool_gives_the_landing_what_it_has() {
    let drained = |from: &str| {
        format!(
            r#"{{ "defaults": {{ "gcd": 0 }},
                 "resources": {{ "pool": {{ "max": "100", "regen_per_sec": "0" }} }},
                 "actions": {{
                   "go": {{ "cast_time": "0", "cooldown": 100, "apply_buff": ["pet"] }},
                   "bite": {{ "cast_time": "0", "cost": {{ "pool": 60 }}, "damage": {{ "stats": {{}} }} }},
                   "blast": {{ "cast_time": "2", "cooldown": 100, "cost": {{ "pool": 60 }}, "cost_from": "{from}", "damage": {{ "stats": {{}} }} }} }},
                 "buffs": {{ "pet": {{ "duration": 100,
                   "periodic": {{ "action": "bite", "period": "100", "first": 1, "paid": true }} }} }},
                 "damage_objective": "hit" }}"#
        )
    };
    let rules = r#"{ "action": "go" }, { "action": "blast" }"#;
    let (_, costs) = run(&drained("landing"), rules, 3.0, sim::Mode::Expected);
    assert_eq!(costs, [(1.0, 40.0), (2.0, 0.0)]);
    let (_, costs) = run(&drained("start"), rules, 3.0, sim::Mode::Expected);
    assert_eq!(costs, [(0.0, 40.0)]);
}

/// `landing` needs a single landing to pay at: on a segmented action it
/// is a compile error naming the action; a misspelled value is refused.
#[test]
fn landing_without_a_cast_time_fails_closed() {
    let seg = r#"{ "defaults": { "gcd": 0 },
        "resources": { "pool": { "max": "1", "regen_per_sec": "1" } },
        "actions": { "ray": { "segments": [ { "duration": 1, "damage": { "stats": {} } } ],
                              "cost": { "pool": 1 }, "cost_from": "landing" } },
        "damage_objective": "hit" }"#;
    let e = try_compile(seg, r#"{ "action": "ray" }"#).unwrap_err();
    assert!(
        e.contains("action `ray`") && e.contains("cost_from: landing"),
        "{e}"
    );
    let bad = charges(Some("lnding"));
    assert!(try_compile(&bad, BLAST_FILLER).is_err());
}
