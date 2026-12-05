//! A resource's starting amount: `ResourceDef::initial`. Without it a
//! pool starts full; with it, at the expression's value. Every pin is
//! hand-derived from the schedule in its comment, with a contrast run
//! (no `initial`) that changes only the setting under test.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg", "start"],
             "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

fn try_compile(simdef: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "spend" }, { "action": "gen" } ] }"#)
            .unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    Ok((plan, sp))
}

/// `spend` (instant, 50 rage) before `gen` (1 s cast, +30 rage), rage
/// capped at 100 with no regen, `initial` as given. The times `spend`
/// starts, in a 5 s fight.
fn spends(initial: &str) -> Result<Vec<f64>, String> {
    let def = format!(
        r#"{{ "resources": {{ "rage": {{ "max": "100", "regen_per_sec": "0" {initial} }} }},
          "actions": {{
            "gen": {{ "cast_time": "1", "gain": {{ "rage": 30.0 }} }},
            "spend": {{ "cast_time": "0", "cost": {{ "rage": 50.0 }},
                       "damage": {{ "stats": {{}} }} }} }},
          "damage_objective": "hit" }}"#
    );
    let (plan, sp) = try_compile(&def)?;
    let build: BuildState =
        serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "start": 40.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5.0 } ] }"#).unwrap();
    let mut out = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted { action, .. } = e.kind {
                if action == "spend" {
                    out.push(e.time);
                }
            }
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(out)
}

/// `initial: "0"`: gen 0→1 (30), 1→2 (60), spend at 2 (10), gen 2→3
/// (40), 3→4 (70), spend at 4. Contrast no `initial` (starts full at
/// 100): spend twice at 0, then the same 2 and 4.
#[test]
fn a_resource_starts_at_its_initial_amount() {
    assert_eq!(spends(r#", "initial": "0""#).unwrap(), [2.0, 4.0]);
    assert_eq!(spends("").unwrap(), [0.0, 0.0, 2.0, 4.0]);
}

/// The expression reads stats: `start` = 40. gen 0→1 (70) spend at 1
/// (20), gen 1→2 (50) spend at 2 (0), gen 2→3, 3→4 (60) spend at 4.
#[test]
fn initial_is_an_expression_over_stats() {
    assert_eq!(spends(r#", "initial": "start""#).unwrap(), [1.0, 2.0, 4.0]);
}

/// Fail closed: a bad expression at compile; above the cap, negative or
/// non-finite at the start of the run, naming the resource.
#[test]
fn a_bad_initial_fails() {
    let e = spends(r#", "initial": "start +""#).unwrap_err();
    assert!(e.contains("resource `rage` initial"), "{e}");
    let e = spends(r#", "initial": "150""#).unwrap_err();
    assert!(
        e.contains("resource `rage` initial") && e.contains("150") && e.contains("max 100"),
        "{e}"
    );
    let e = spends(r#", "initial": "0 - 1""#).unwrap_err();
    assert!(e.contains("resource `rage` initial"), "{e}");
}
