//! Delayed free casts: `EffectDef::DelayedCast`. Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! contrast run (an immediate `cast_action`, a shorter fight, the other
//! event order) that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg × (1 + marked)` with
//! `dmg = 100`, where the `marked` condition is driven by the `mark`
//! buff: a cast deals 100, or 200 when measured with the mark up.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "conditions": ["marked"],
             "pipeline": [ { "name": "hit", "expr": "dmg * (1 + marked)" } ],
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

/// The run's report, and every cast start (free casts included) as
/// `(time, action)`, in both modes: EV and a seeded Monte Carlo run
/// agree exactly here (nothing is random).
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<(f64, String)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted { action, .. } = e.kind {
                starts.push((e.time, action.to_string()));
            }
        },
    )
    .unwrap();
    let mc = sim::run(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::MonteCarlo {
            iterations: 2,
            seed: 7,
        },
    )
    .unwrap();
    assert_eq!(mc.total.total_damage, report.total.total_damage);
    (report, starts)
}

fn times(starts: &[(f64, String)], action: &str) -> Vec<f64> {
    starts
        .iter()
        .filter(|(_, a)| a == action)
        .map(|(t, _)| *t)
        .collect()
}

/// `bolt` (2s cast) fires `comet` through `effect`; `zap` (instant, no
/// GCD, 100s cooldown) marks for 10s once a bolt has landed.
fn bolt_comet(effect: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "2", "damage": {{}} }},
            "comet": {{ "cast_time": "0", "damage": {{}} }},
            "zap": {{ "cast_time": "0", "cooldown": 100, "damage": {{}},
                     "effects": [ {{ "apply_buff": "mark" }} ] }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }} }},
          "procs": {{ "fall": {{ "trigger": "on_cast", "chance": "1", "actions": ["bolt"],
                                "effects": [ {effect} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

const ZAP_THEN_BOLT: &str = r#"{ "rules": [
      { "action": "zap", "when": "casts.bolt >= 1" },
      { "action": "bolt" } ] }"#;

/// After 1s, 5s fight: bolt 0→2 (100), its comet lands at 3; zap at 2
/// (100, measured before its mark) marks; bolt 2→4 (200), its comet
/// lands at 5, the horizon. Both comets land marked: 100 + 100 + 200 +
/// 200 + 200 = 800, and `casts.comet` counts at the landing (2).
/// Contrast, `cast_action` (immediate): the first comet lands at 2,
/// before zap, unmarked — 700. Contrast, a 4.5s fight: the second comet
/// would land past the horizon and never does — 600.
#[test]
fn a_delayed_cast_lands_after_its_delay_against_the_live_world() {
    let def = bolt_comet(r#"{ "delayed_cast": { "action": "comet", "after": 1.0 } }"#);
    let (r, starts) = run(&def, ZAP_THEN_BOLT, 5.0);
    assert_eq!(times(&starts, "comet"), [3.0, 5.0]);
    assert_eq!(r.total.total_damage, 800.0);
    assert_eq!(r.actions["comet"].casts, 2);

    let now = bolt_comet(r#"{ "cast_action": "comet" }"#);
    let (r, starts) = run(&now, ZAP_THEN_BOLT, 5.0);
    assert_eq!(times(&starts, "comet"), [2.0, 4.0]);
    assert_eq!(r.total.total_damage, 700.0);

    let (r, starts) = run(&def, ZAP_THEN_BOLT, 4.5);
    assert_eq!(times(&starts, "comet"), [3.0]);
    assert_eq!(r.total.total_damage, 600.0);
    assert_eq!(r.actions["comet"].casts, 1);
}

/// After 0: the comet lands at 2 but after the firing transaction and
/// the decision there, so zap's mark (instant, at 2) is up — 200, total
/// 100 + 100 + 200 = 400 over a 2.5s fight. Contrast, `cast_action`: it
/// runs inside bolt's completion, before zap — 100, total 300.
#[test]
fn a_zero_delay_lands_after_the_firing_transaction() {
    let def = bolt_comet(r#"{ "delayed_cast": { "action": "comet", "after": 0 } }"#);
    let (r, starts) = run(&def, ZAP_THEN_BOLT, 2.5);
    assert_eq!(times(&starts, "comet"), [2.0]);
    assert_eq!(r.total.total_damage, 400.0);
    let now = bolt_comet(r#"{ "cast_action": "comet" }"#);
    let (r, _) = run(&now, ZAP_THEN_BOLT, 2.5);
    assert_eq!(r.total.total_damage, 300.0);
}

/// zap (instant, at 0) fires a comet 2s later; bolt (2s, marks on
/// landing) starts at 0 too, so its completion and the comet land at 2.
/// The comet was scheduled first. `scheduled` (the default): it lands
/// first, unmarked — comet 100 + zap 100 + bolt 100 = 300. Under
/// `completions_first` the bolt lands first and marks it — 400.
#[test]
fn a_delayed_cast_orders_with_the_rest_class() {
    let def = |order: &str| {
        format!(
            r#"{{ {order} "actions": {{
                "bolt": {{ "cast_time": "2", "cooldown": 100, "damage": {{}},
                          "effects": [ {{ "apply_buff": "mark" }} ] }},
                "comet": {{ "cast_time": "0", "damage": {{}} }},
                "zap": {{ "cast_time": "0", "cooldown": 100, "damage": {{}} }} }},
              "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }} }},
              "procs": {{ "fall": {{ "trigger": "on_cast", "chance": "1", "actions": ["zap"],
                  "effects": [ {{ "delayed_cast": {{ "action": "comet", "after": 2 }} }} ] }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "zap" }, { "action": "bolt" } ] }"#;
    let (r, starts) = run(&def(""), rot, 3.0);
    assert_eq!(times(&starts, "comet"), [2.0]);
    assert_eq!(times(&starts, "bolt"), [0.0]);
    assert_eq!(r.total.total_damage, 300.0);
    let (r, _) = run(
        &def(r#""defaults": { "event_order": "completions_first" },"#),
        rot,
        3.0,
    );
    assert_eq!(r.total.total_damage, 400.0);
}

/// Bad configs fail at parse or compile, naming what is wrong.
#[test]
fn delayed_cast_config_fails_closed() {
    let rot = r#"{ "rules": [ { "action": "bolt" } ] }"#;
    let err = |def: &str| try_compile(def, rot).unwrap_err();
    let e = err(&bolt_comet(
        r#"{ "delayed_cast": { "action": "nope", "after": 1 } }"#,
    ));
    assert!(
        e.contains("unknown action `nope` in a `delayed_cast`"),
        "{e}"
    );
    let e = err(&bolt_comet(
        r#"{ "delayed_cast": { "action": "comet", "after": -1 } }"#,
    ));
    assert!(e.contains("`after` must be finite and >= 0, got -1"), "{e}");
    let e = err(&bolt_comet(r#"{ "delayed_cast": { "action": "comet" } }"#));
    assert!(e.contains("missing field `after`"), "{e}");
    let e = err(&bolt_comet(
        r#"{ "delayed_cast": { "action": "comet", "after": 1, "delay": 1 } }"#,
    ));
    assert!(e.contains("unknown field `delay`"), "{e}");
    let e = err(&bolt_comet(
        r#"{ "delayed_cast": { "action": "comet", "after": 1 }, "apply_buff": "mark" }"#,
    ));
    assert!(e.contains("exactly one of"), "{e}");
    // Proc-only: not on an action, not on a segment.
    let on_action = r#"{ "actions": {
        "bolt": { "cast_time": "2", "damage": {},
                  "effects": [ { "delayed_cast": { "action": "comet", "after": 1 } } ] },
        "comet": { "cast_time": "0", "damage": {} } },
      "damage_objective": "hit" }"#;
    let e = err(on_action);
    assert!(
        e.contains("a `delayed_cast` effect is not allowed on an action"),
        "{e}"
    );
    let on_segment = r#"{ "actions": {
        "bolt": { "segments": [ { "duration": 1, "damage": {},
                  "effects": [ { "delayed_cast": { "action": "comet", "after": 1 } } ] } ] },
        "comet": { "cast_time": "0", "damage": {} } },
      "damage_objective": "hit" }"#;
    let e = err(on_segment);
    assert!(
        e.contains("segment 0: a `delayed_cast` effect is not allowed"),
        "{e}"
    );
    // The target must be unsegmented.
    let segmented = r#"{ "actions": {
        "bolt": { "cast_time": "2", "damage": {} },
        "comet": { "segments": [ { "duration": 1, "damage": {} } ] } },
      "procs": { "fall": { "trigger": "on_cast", "chance": "1",
          "effects": [ { "delayed_cast": { "action": "comet", "after": 1 } } ] } },
      "damage_objective": "hit" }"#;
    let e = err(segmented);
    assert!(e.contains("names `comet`, a segmented action"), "{e}");
}
