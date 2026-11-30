//! Travel: `ActionDef::travel`. A travelling cast's hit procs roll at its
//! impact, `travel` seconds after it lands. Every pin is hand-derived
//! from the schedule in its comment, and each comes with a contrast run
//! (no travel, another travel, the other event order) that changes only
//! the setting under test.
//!
//! The fixture is a one-stat game with a crit event, `hit = dmg × (1 +
//! marked) × crit factor` with `dmg = 100`, where the `marked` condition
//! is driven by the `mark` buff. Crit chance is 0 or 100, so the seeded
//! Monte Carlo runs are deterministic.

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

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 0.0 } }"#).unwrap()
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

/// A Monte Carlo run's report, and every proc firing as `(time, proc,
/// the cast it is traced under as "action#n")`, `n` counting that
/// action's casts from 1.
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<(f64, String, String)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut cast_action = std::collections::BTreeMap::new();
    let mut fired = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        mc(),
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action, cast_id, ..
            } => {
                let n = cast_action
                    .values()
                    .filter(|a: &&String| a.starts_with(action))
                    .count();
                cast_action.insert(cast_id, format!("{action}#{}", n + 1));
            }
            SimEventKind::ProcFired { proc, cast_id, .. } => {
                fired.push((e.time, proc.to_string(), cast_action[&cast_id].clone()));
            }
            _ => {}
        },
    )
    .unwrap();
    (report, fired)
}

/// `bolt` (2s cast, `travel` as given, crit chance `crit`) has an
/// `on_hit` proc `brand` (marks for 10s) and `on_crit` / `on_non_crit`
/// procs that only count.
fn bolt(travel: &str, crit: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "2", {travel}
                      "damage": {{ "stats": {{ "crit_chance": "{crit}" }} }} }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }}, "tally": {{ "duration": 1.0 }} }},
          "procs": {{
            "brand": {{ "trigger": "on_hit", "chance": "1", "actions": ["bolt"],
                       "effects": [ {{ "apply_buff": "mark" }} ] }},
            "crit_seen": {{ "trigger": "on_crit", "chance": "1", "actions": ["bolt"], "effects": [ {{ "apply_buff": "tally" }} ] }},
            "miss_seen": {{ "trigger": "on_non_crit", "chance": "1", "actions": ["bolt"], "effects": [ {{ "apply_buff": "tally" }} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

const BOLT: &str = r#"{ "rules": [ { "action": "bolt" } ] }"#;

fn times(fired: &[(f64, String, String)], proc: &str) -> Vec<f64> {
    fired
        .iter()
        .filter(|(_, p, _)| p == proc)
        .map(|(t, _, _)| *t)
        .collect()
}

/// A 5s fight of bolts at 0→2 and 2→4 (each measured at its landing).
/// Travel 2.5: bolt 1's impact marks at 4.5, after bolt 2 lands
/// unmarked — 100 + 100 = 200; bolt 2's impact (6.5) is past the
/// horizon, so `brand` fires once. Contrast, no travel: bolt 1 marks at
/// 2 and bolt 2 lands marked — 300, `brand` at 2 and 4. Contrast, travel
/// 1: the impacts land at 3 and 5 (the horizon itself: it happens) —
/// 300, two fires. Travel 0 is no travel, the default.
#[test]
fn hit_procs_roll_at_the_impact() {
    let (r, fired) = run(&bolt(r#""travel": 2.5,"#, "0"), BOLT, 5.0);
    assert_eq!(r.total.total_damage, 200.0);
    assert_eq!(times(&fired, "brand"), [4.5]);
    assert_eq!(r.proc_counts["brand"], 1);

    let (r, fired) = run(&bolt("", "0"), BOLT, 5.0);
    assert_eq!(r.total.total_damage, 300.0);
    assert_eq!(times(&fired, "brand"), [2.0, 4.0]);

    let (r, fired) = run(&bolt(r#""travel": 1.0,"#, "0"), BOLT, 5.0);
    assert_eq!(r.total.total_damage, 300.0);
    assert_eq!(times(&fired, "brand"), [3.0, 5.0]);

    let (r, fired) = run(&bolt(r#""travel": 0,"#, "0"), BOLT, 5.0);
    assert_eq!(r.total.total_damage, 300.0);
    assert_eq!(times(&fired, "brand"), [2.0, 4.0]);
}

/// The crit outcome travels with the impact: at crit chance 100 the one
/// in-fight impact (bolt 1's, at 2.5 over a 3s fight, travel 0.5) fires
/// `crit_seen` and not `miss_seen`; at 0 the reverse. Both at 2.5, traced
/// under bolt's cast.
#[test]
fn the_crit_outcome_is_the_landings() {
    let (r, fired) = run(&bolt(r#""travel": 0.5,"#, "100"), BOLT, 3.0);
    assert_eq!(times(&fired, "crit_seen"), [2.5]);
    assert!(times(&fired, "miss_seen").is_empty());
    assert_eq!(r.total.total_damage, 200.0);
    // Traced under bolt 1, the cast that landed it, though bolt 2 is
    // the cast in flight at 2.5.
    assert!(fired.iter().all(|(_, _, a)| a == "bolt#1"), "{fired:?}");

    let (_, fired) = run(&bolt(r#""travel": 0.5,"#, "0"), BOLT, 3.0);
    assert!(times(&fired, "crit_seen").is_empty());
    assert_eq!(times(&fired, "miss_seen"), [2.5]);
}

/// `seal` (on_hit, chance `buff.mark`) reads the impact's world. zap
/// (instant, 100s cooldown) marks at 2, right after bolt 1 lands. Travel
/// 0.5: both impacts (2.5, 4.5) see the mark — two seals. Contrast, no
/// travel: bolt 1's roll at 2 precedes zap — one seal (bolt 2's, at 4).
#[test]
fn the_chance_is_read_at_the_impact() {
    let def = |travel: &str| {
        format!(
            r#"{{ "actions": {{
                "bolt": {{ "cast_time": "2", {travel} "damage": {{}} }},
                "zap": {{ "cast_time": "0", "cooldown": 100, "effects": [ {{ "apply_buff": "mark" }} ] }} }},
              "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }}, "tally": {{ "duration": 1.0 }} }},
              "procs": {{ "seal": {{ "trigger": "on_hit", "chance": "buff.mark", "actions": ["bolt"],
                                    "effects": [ {{ "apply_buff": "tally" }} ] }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot =
        r#"{ "rules": [ { "action": "zap", "when": "casts.bolt >= 1" }, { "action": "bolt" } ] }"#;
    let (_, fired) = run(&def(r#""travel": 0.5,"#), rot, 5.0);
    assert_eq!(times(&fired, "seal"), [2.5, 4.5]);
    let (_, fired) = run(&def(""), rot, 5.0);
    assert_eq!(times(&fired, "seal"), [4.0]);
}

/// Bolt 1's impact (travel 2) and bolt 2's landing coincide at 4. The
/// impact was scheduled first. `scheduled` (the default): it marks
/// before bolt 2 lands — 100 + 200 = 300 over 4s. Under
/// `completions_first` bolt 2 lands first, unmarked — 200.
#[test]
fn an_impact_orders_with_the_rest_class() {
    let order = |o: &str| bolt(r#""travel": 2.0,"#, "0").replacen('{', &format!("{{ {o}"), 1);
    let (r, _) = run(&order(""), BOLT, 4.0);
    assert_eq!(r.total.total_damage, 300.0);
    let (r, _) = run(
        &order(r#""defaults": { "event_order": "completions_first" },"#),
        BOLT,
        4.0,
    );
    assert_eq!(r.total.total_damage, 200.0);
}

/// Expected mode refuses travel; bad values and segmented actions fail
/// at compile.
#[test]
fn travel_fails_closed() {
    let (plan, sp) = try_compile(&bolt(r#""travel": 1.0,"#, "0"), BOLT).unwrap();
    let e = sim::run(&plan, &sp, &build(), &scenario(5.0), sim::Mode::Expected).unwrap_err();
    assert!(
        e.what
            .contains("action `bolt` has `travel`, which Mode::Expected does not model"),
        "{}",
        e.what
    );
    // No travel, or travel 0: Expected runs.
    for t in ["", r#""travel": 0,"#] {
        let (plan, sp) = try_compile(&bolt(t, "0"), BOLT).unwrap();
        sim::run(&plan, &sp, &build(), &scenario(5.0), sim::Mode::Expected).unwrap();
    }
    let e = try_compile(&bolt(r#""travel": -1,"#, "0"), BOLT).unwrap_err();
    assert!(
        e.contains("`travel` must be finite and >= 0, got -1"),
        "{e}"
    );
    let segmented = r#"{ "actions": {
        "bolt": { "travel": 1, "segments": [ { "duration": 1, "damage": {} } ] } },
      "damage_objective": "hit" }"#;
    let e = try_compile(segmented, BOLT).unwrap_err();
    assert!(
        e.contains("`travel` on a segmented action is not supported"),
        "{e}"
    );
    let e = try_compile(&bolt(r#""travle": 1,"#, "0"), BOLT).unwrap_err();
    assert!(e.contains("did you mean `travel`"), "{e}");
}
