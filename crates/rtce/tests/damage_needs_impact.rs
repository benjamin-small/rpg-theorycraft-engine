//! `ActionDef::damage_needs_impact`: a travelling cast deals its damage
//! only if its impact happens. One still in flight at the fight's end
//! (impact past the horizon) deals none, as SimulationCraft drops a
//! projectile in flight when the iteration ends. Free casts (a proc's
//! `cast_action`, a periodic tick, a delayed cast) travel too. Every pin
//! is hand-derived from the schedule in its comment, with a contrast run
//! that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg` with `dmg = 100`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim;
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

fn try_compile(simdef: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "bolt" } ] }"#).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    Ok((plan, sp))
}

fn run(simdef: &str, seconds: f64) -> sim::SimReport {
    let (plan, sp) = try_compile(simdef).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mode = sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 7,
    };
    sim::run(&plan, &sp, &build, &scenario, mode).unwrap()
}

/// `bolt`: a 1 s cast with `bolt_extra` (its travel and the setting);
/// each landing free-casts `shot` (with `shot_extra`), and applies
/// `imp`, whose 1 s periodic tick free-casts `spark` (`spark_extra`)
/// for 2.5 s. No GCD.
fn simdef(bolt_extra: &str, shot_extra: &str, spark_extra: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 0 }},
             "actions": {{
               "bolt": {{ "cast_time": "1", {bolt_extra} "damage": {{ "stats": {{}} }},
                          "effects": [ {{ "apply_buff": "imp" }} ] }},
               "shot": {{ "cast_time": "0", {shot_extra} "damage": {{ "stats": {{}} }} }},
               "spark": {{ "cast_time": "0", {spark_extra} "damage": {{ "stats": {{}} }} }} }},
             "buffs": {{ "imp": {{ "duration": 2.5,
                                   "periodic": {{ "action": "spark", "period": 1 }} }} }},
             "procs": {{ "fire": {{ "trigger": "on_cast", "chance": "1", "actions": ["bolt"],
                                   "effects": [ {{ "cast_action": "shot" }} ] }} }},
             "damage_objective": "hit" }}"#
    )
}

fn dmg(r: &sim::SimReport, a: &str) -> f64 {
    r.actions[a].damage
}

const NEEDS: &str = r#""travel": 1.5, "damage_needs_impact": true,"#;

/// A 10 s fight: bolts land at 1, 2, …, 10. Travel 1.5 with the setting:
/// impacts at 2.5 … 11.5, those past 10 (landings 9 and 10) deal
/// nothing — 8 × 100. Contrast, travel alone (the default): every
/// landing deals its damage, 1000.
#[test]
fn a_cast_in_flight_at_the_end_deals_nothing() {
    let r = run(&simdef(NEEDS, "", ""), 10.0);
    assert_eq!(dmg(&r, "bolt"), 800.0);
    assert_eq!(r.actions["bolt"].casts, 10);
    let r = run(&simdef(r#""travel": 1.5,"#, "", ""), 10.0);
    assert_eq!(dmg(&r, "bolt"), 1000.0);
}

/// An impact exactly at the horizon happens: travel 1, landings 1 … 10,
/// impacts 2 … 11 — only landing 10's (11) is lost, 900.
#[test]
fn an_impact_at_the_horizon_counts() {
    let r = run(
        &simdef(r#""travel": 1, "damage_needs_impact": true,"#, "", ""),
        10.0,
    );
    assert_eq!(dmg(&r, "bolt"), 900.0);
}

/// Free casts travel too. `shot` (a proc's `cast_action` at each bolt
/// landing, 1 … 10) with travel 1.5: 8 × 100. `spark` ticks every
/// second of each 2.5 s `imp` (refreshed at each landing, so its clock
/// ticks at 2, 3, …, 10): with travel 1.5, those after 8.5 (9 and 10)
/// are lost — 7 × 100 of 9. Contrast, without the setting: 1000 and 900.
#[test]
fn free_casts_travel_too() {
    let r = run(&simdef("", NEEDS, NEEDS), 10.0);
    assert_eq!(dmg(&r, "shot"), 800.0);
    assert_eq!(dmg(&r, "spark"), 700.0);
    assert_eq!(dmg(&r, "bolt"), 1000.0);
    let t = r#""travel": 1.5,"#;
    let r = run(&simdef("", t, t), 10.0);
    assert_eq!(dmg(&r, "shot"), 1000.0);
    assert_eq!(dmg(&r, "spark"), 900.0);
}

/// Fail closed: the setting without travel has no impact to wait for.
#[test]
fn it_needs_travel() {
    let e = try_compile(&simdef(r#""damage_needs_impact": true,"#, "", "")).unwrap_err();
    assert!(
        e.contains("damage_needs_impact") && e.contains("travel"),
        "{e}"
    );
}
