//! Per-instance periodic ticks: `PeriodicDef::per_instance`. Every
//! instance of an `add_independent` buff (a summoned pet) ticks on its
//! own clock from its own application, and pays its own partial tick at
//! its own expiry. Every pin is hand-derived from the schedule in its
//! comment, with a contrast run (one shared clock) that changes only the
//! setting under test.
//!
//! The fixture is a one-stat game with a crit event, `hit = dmg × (1 +
//! marked) × crit factor 2` with `dmg = 100`. Crit chance is 0 or 100,
//! so the seeded Monte Carlo runs are deterministic.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg", "crit_chance"], "conditions": ["marked"],
             "events": { "crit": { "chance": "crit_chance / 100", "factor": "2" } },
             "pipeline": [ { "name": "hit", "expr": "dmg * (1 + marked) * event_factors",
                             "branched": true } ],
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

fn build(crit: f64) -> BuildState {
    serde_json::from_str(&format!(
        r#"{{ "stats": {{ "dmg": 100.0, "crit_chance": {crit} }} }}"#
    ))
    .unwrap()
}

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

fn mc() -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 7,
    }
}

/// A tick as `(time, triggered_by, damage)`.
type Ticks = Vec<(f64, Option<String>, f64)>;

/// A run's report and every landing of `action` as `(time,
/// triggered_by, damage)`.
fn run_mode(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    crit: f64,
    mode: sim::Mode,
    action: &str,
) -> Result<(sim::SimReport, Ticks), String> {
    let (plan, sp) = try_compile(simdef, rotation)?;
    let mut started: Vec<(u64, f64, Option<String>)> = Vec::new();
    let mut ticks = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(crit),
        &scenario(seconds),
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action: a,
                cast_id,
                triggered_by,
                ..
            } if a == action => {
                started.push((cast_id, e.time, triggered_by.map(str::to_string)));
            }
            SimEventKind::CastLanded {
                cast_id, damage, ..
            } => {
                if let Some((_, t, by)) = started.iter().find(|(id, _, _)| *id == cast_id) {
                    ticks.push((*t, by.clone(), damage.unwrap_or(0.0)));
                }
            }
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((report, ticks))
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Ticks) {
    run_mode(simdef, rotation, seconds, 0.0, mc(), "tick").unwrap()
}

fn times(ticks: &Ticks) -> Vec<f64> {
    ticks.iter().map(|(t, _, _)| *t).collect()
}

/// `pet` (`add_independent`, `max` stacks, 5 s) ticks `tick` (100) every
/// 2 s, `partial`, one clock per instance when `per`. `summon` (instant)
/// applies it at 0; `summon_1` (a 1 s cast) at 1; `dismiss` (a 2.5 s
/// cast, landing at 3.5) removes the stack expiring first.
fn pets(per: bool, max: u32) -> String {
    format!(
        r#"{{ "actions": {{
            "tick": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "summon": {{ "cast_time": "0", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }},
            "summon_1": {{ "cast_time": "1", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }},
            "dismiss": {{ "cast_time": "2.5", "cooldown": 100.0, "effects": [ {{ "remove_stack": "pet" }} ] }} }},
          "buffs": {{
            "pet": {{ "duration": 5.0, "on_reapply": "add_independent", "max_stacks": {max},
                      "periodic": {{ "action": "tick", "period": "2", "partial": true,
                                     "per_instance": {per} }} }} }},
          "damage_objective": "hit" }}"#
    )
}

const TWO: &str = r#"{ "rules": [ { "action": "summon" }, { "action": "summon_1" } ] }"#;

/// Pets at 0 (up to 5) and 1 (up to 6): A ticks at 2, 4 and half a tick
/// at its expiry 5; B at 3, 5 and half at 6: 500. Contrast one shared
/// clock (from 0, window 0 → 6): 2, 4, 6: 300.
#[test]
fn each_instance_ticks_on_its_own_clock() {
    let (r, ticks) = run(&pets(true, 5), TWO, 10.0);
    assert_eq!(times(&ticks), [2.0, 3.0, 4.0, 5.0, 5.0, 6.0]);
    assert_eq!(r.total.total_damage, 500.0);
    let (r, ticks) = run(&pets(false, 5), TWO, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 300.0);
}

/// A removal at 3.5 ends A (the first to expire), with no partial tick:
/// A 2; B 3, 5, half at 6: 350. An eviction at the cap likewise: with
/// one stack, B evicts A at 1: B 3, 5, half at 6: 250.
#[test]
fn a_removed_or_evicted_instance_stops_ticking() {
    let dismiss = r#"{ "rules": [ { "action": "summon" }, { "action": "summon_1" }, { "action": "dismiss" } ] }"#;
    let (r, ticks) = run(&pets(true, 5), dismiss, 10.0);
    assert_eq!(times(&ticks), [2.0, 3.0, 5.0, 6.0]);
    assert_eq!(r.total.total_damage, 350.0);
    let (r, ticks) = run(&pets(true, 1), TWO, 10.0);
    assert_eq!(times(&ticks), [3.0, 5.0, 6.0]);
    assert_eq!(r.total.total_damage, 250.0);
}

/// Expected mode runs the same clocks: 500.
#[test]
fn expected_mode_matches() {
    let (r, _) = run_mode(&pets(true, 5), TWO, 10.0, 0.0, sim::Mode::Expected, "tick").unwrap();
    assert_eq!(r.total.total_damage, 500.0);
}

/// Fail closed: `per_instance` on any other reapply policy.
#[test]
fn per_instance_needs_add_independent() {
    let def = pets(true, 5).replace("add_independent", "add_refresh_all");
    let e = try_compile(&def, TWO).unwrap_err();
    assert!(
        e.contains("buff `pet` periodic") && e.contains("add_independent"),
        "{e}"
    );
}
