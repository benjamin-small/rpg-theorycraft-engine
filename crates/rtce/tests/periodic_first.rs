//! A periodic clock's first tick: `PeriodicDef::first`. A clock that
//! starts off-phase (a summoned pet's first attack, a guardian's first
//! spell) ticks `first` seconds after it starts, then every `period`.
//! Every pin is hand-derived from the schedule in its comment, with a
//! contrast run (no `first`) that changes only the setting under test.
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

/// `pet` (5 s) ticks `tick` (100) every 2 s, `partial`, its
/// first tick `first` s in (none when `first` is empty); one clock per
/// instance when `per`. `summon` (instant) applies it at 0, `summon_1`
/// (a 1 s cast) at 1.
fn pets(per: bool, first: &str) -> String {
    let first = if first.is_empty() {
        String::new()
    } else {
        format!(r#", "first": {first}"#)
    };
    let (policy, max) = if per {
        ("add_independent", 5)
    } else {
        ("refresh", 1)
    };
    format!(
        r#"{{ "actions": {{
            "tick": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "summon": {{ "cast_time": "0", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }},
            "summon_1": {{ "cast_time": "1", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }} }},
          "buffs": {{
            "pet": {{ "duration": 5.0, "on_reapply": "{policy}", "max_stacks": {max},
                      "periodic": {{ "action": "tick", "period": "2", "partial": true,
                                     "per_instance": {per}{first} }} }} }},
          "damage_objective": "hit" }}"#
    )
}

const ONE: &str = r#"{ "rules": [ { "action": "summon" } ] }"#;
const TWO: &str = r#"{ "rules": [ { "action": "summon" }, { "action": "summon_1" } ] }"#;

/// One clock from 0, first tick at 0.5: 0.5, 2.5, 4.5, and at the expiry
/// 5 a partial share (5 - 4.5) / 2 = 0.25: 325. Contrast: 2, 4, half at
/// 5: 250.
#[test]
fn the_first_tick_lands_first_seconds_in() {
    let (r, ticks) = run(&pets(false, "0.5"), ONE, 10.0);
    assert_eq!(times(&ticks), [0.5, 2.5, 4.5, 5.0]);
    assert_eq!(r.total.total_damage, 325.0);
    let (r, ticks) = run(&pets(false, ""), ONE, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 5.0]);
    assert_eq!(r.total.total_damage, 250.0);
}

/// Each instance's clock has its own first tick: A (0 to 5) 0.5, 2.5,
/// 4.5, a quarter at 5; B (1 to 6) 1.5, 3.5, 5.5, a quarter at 6: 650.
/// Contrast: A 2, 4, half at 5; B 3, 5, half at 6: 500.
#[test]
fn each_instance_waits_its_own_first() {
    let (r, ticks) = run(&pets(true, "0.5"), TWO, 10.0);
    assert_eq!(times(&ticks), [0.5, 1.5, 2.5, 3.5, 4.5, 5.0, 5.5, 6.0]);
    assert_eq!(r.total.total_damage, 650.0);
    let (r, _) = run(&pets(true, ""), TWO, 10.0);
    assert_eq!(r.total.total_damage, 500.0);
}

/// `first` 0 ticks at the start instant, then every period: 0, 2, 4,
/// half at 5: 350.
#[test]
fn a_zero_first_ticks_at_the_start() {
    let (r, ticks) = run(&pets(false, "0"), ONE, 10.0);
    assert_eq!(times(&ticks), [0.0, 2.0, 4.0, 5.0]);
    assert_eq!(r.total.total_damage, 350.0);
}

/// An expiry before the first tick pays the share of the FIRST interval:
/// first 8 > the 5 s window, so at 5 a share 5 / 8: 62.5.
#[test]
fn a_partial_before_the_first_tick_is_a_share_of_first() {
    let (r, ticks) = run(&pets(false, "8"), ONE, 10.0);
    assert_eq!(times(&ticks), [5.0]);
    assert_eq!(r.total.total_damage, 62.5);
}

/// `first` is an expression read at the clock's start: `1 + buff.pet`
/// is 2 there (the window is open), so 2, 4, half at 5: 250.
#[test]
fn first_is_read_at_the_start_with_the_buff_up() {
    let (r, ticks) = run(&pets(false, r#""1 + buff.pet""#), ONE, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 5.0]);
    assert_eq!(r.total.total_damage, 250.0);
}

/// Expected mode runs the same first ticks: 650.
#[test]
fn expected_mode_matches() {
    let (r, _) = run_mode(
        &pets(true, "0.5"),
        TWO,
        10.0,
        0.0,
        sim::Mode::Expected,
        "tick",
    )
    .unwrap();
    assert_eq!(r.total.total_damage, 650.0);
}

/// Fail closed: a negative or non-finite first is a run error naming the
/// buff and the instant.
#[test]
fn a_negative_first_fails_closed() {
    let e = run_mode(&pets(false, r#""0 - 1""#), ONE, 10.0, 0.0, mc(), "tick").unwrap_err();
    assert!(
        e.contains("buff `pet` periodic") && e.contains("first") && e.contains("t=0"),
        "{e}"
    );
}
