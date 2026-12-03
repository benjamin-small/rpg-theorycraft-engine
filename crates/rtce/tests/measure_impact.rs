//! `measure: "impact"`: a travelling cast's outcome (its crit) is drawn
//! at its landing and priced at its impact: its damage and bank deposits
//! are measured in the impact's world. Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! contrast run (`cast_complete`) that changes only the setting under
//! test.
//!
//! The fixture is a one-stat game with a crit event, `hit = dmg × (1 +
//! marked) × crit factor 2` with `dmg = 100`. `bolt` (1 s cast, travel
//! 0.5) applies the 10 s `mark` buff in its own effects, at its landing,
//! so a cast measured at its landing (before its effects) sees the world
//! without its own mark, and one measured at its impact sees it. Crit
//! chance is 0 or 100, so the seeded Monte Carlo runs are deterministic.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimCrit, SimEvent, SimEventKind};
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
    let rotation: Rotation = serde_json::from_str(rotation).unwrap();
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

/// What a run traced, in order: `(time, what)`.
struct Run {
    total: f64,
    trace: Vec<(f64, String)>,
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> Run {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut trace = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        sim::Mode::MonteCarlo {
            iterations: 1,
            seed: 7,
        },
        0,
        |e: SimEvent<'_>| {
            let what = match e.kind {
                SimEventKind::CastLanded { damage, crit, .. } => {
                    format!("landed {damage:?} {crit:?}")
                }
                SimEventKind::ImpactLanded { damage, crit, .. } => {
                    format!("impact {damage:?} {crit:?}")
                }
                SimEventKind::ProcFired { proc, .. } => format!("proc {proc}"),
                _ => return,
            };
            trace.push((e.time, what));
        },
    )
    .unwrap();
    Run {
        total: report.total.total_damage,
        trace,
    }
}

/// `bolt` with `measure` (`""` for none), `travel` and crit chance
/// `crit`; `seen` counts its crits and `burn` is an optional bank.
fn bolt(measure: &str, travel: &str, crit: &str, extra_buffs: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "1", {travel} {measure}
                      "damage": {{ "stats": {{ "crit_chance": "{crit}" }} }},
                      "effects": [ {{ "apply_buff": "mark" }} ] }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }},
                      "tally": {{ "duration": 1.0 }} {extra_buffs} }},
          "procs": {{
            "seen": {{ "trigger": "on_crit", "chance": "1", "actions": ["bolt"],
                       "effects": [ {{ "apply_buff": "tally" }} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

const IMPACT: &str = r#""measure": "impact","#;
const COMPLETE: &str = r#""measure": "cast_complete","#;
const TRAVEL: &str = r#""travel": 0.5,"#;
const BOLT: &str = r#"{ "rules": [ { "action": "bolt" } ] }"#;

/// 3 s: bolts land at 1, 2 and 3; impacts at 1.5 and 2.5 (3.5 is past
/// the horizon). Measured at the impact, bolt 1 sees its own mark: 200 +
/// 200 = 400, its landing traced without damage and its impact with it.
/// Contrast, `cast_complete`: measured at the landing, bolt 1 is
/// unmarked and bolt 3 counts: 100 + 200 + 200 = 500.
#[test]
fn damage_is_measured_at_the_impact() {
    let r = run(&bolt(IMPACT, TRAVEL, "0", ""), BOLT, 3.0);
    assert_eq!(r.total, 400.0);
    let crit = SimCrit::Shared { critical: false };
    assert_eq!(
        r.trace,
        [
            (1.0, "landed None None".to_string()),
            (1.5, format!("impact 200.0 {crit:?}")),
            (2.0, "landed None None".to_string()),
            (2.5, format!("impact 200.0 {crit:?}")),
            (3.0, "landed None None".to_string()),
        ]
    );
    let off = run(&bolt(COMPLETE, TRAVEL, "0", ""), BOLT, 3.0);
    assert_eq!(off.total, 500.0);
    assert!(off.trace.iter().all(|(_, w)| !w.starts_with("impact")));
}

/// The crit is drawn at the landing (SimulationCraft rolls it at
/// execute) and priced at the impact; the hit procs roll against it at
/// the impact. Crit chance `100 × buff.mark`: bolt 1 is drawn unmarked
/// (no crit) and priced marked (200), bolt 2 drawn marked (crit) and
/// priced marked (400): 600, `seen` firing at 2.5 only. A crit drawn at
/// the impact would give 800 and fire at 1.5 too. Contrast,
/// `cast_complete`: bolt 1 misses at its landing (100), bolts 2 and 3
/// crit (400 each): 900.
#[test]
fn the_crit_is_drawn_at_the_landing_and_priced_at_the_impact() {
    let seen = |r: &Run| -> Vec<f64> {
        r.trace
            .iter()
            .filter(|(_, w)| w == "proc seen")
            .map(|(t, _)| *t)
            .collect()
    };
    let r = run(&bolt(IMPACT, TRAVEL, "100 * buff.mark", ""), BOLT, 3.0);
    assert_eq!(r.total, 600.0);
    assert_eq!(seen(&r), [2.5]);
    let off = run(&bolt(COMPLETE, TRAVEL, "100 * buff.mark", ""), BOLT, 3.0);
    assert_eq!(off.total, 900.0);
    assert_eq!(seen(&off), [2.5]);
}

/// Bank deposits are made from the impact's measurement. One bolt (lands
/// at 1, impact 1.5), and `burn` banks `hit` over 2 s: the whole deposit
/// pays out inside the 10 s fight, so the total is twice the hit.
/// Impact: 200 + 200 = 400. Contrast, `cast_complete`: 100 + 100 = 200.
#[test]
fn bank_deposits_are_made_from_the_impact() {
    let once = r#"{ "rules": [ { "action": "bolt", "when": "casts.bolt < 1" } ] }"#;
    let burn = r#", "burn": { "duration": 2.0, "bank": { "objective": "hit", "period": 1.0 } }"#;
    assert_eq!(
        run(&bolt(IMPACT, TRAVEL, "0", burn), once, 10.0).total,
        400.0
    );
    assert_eq!(
        run(&bolt(COMPLETE, TRAVEL, "0", burn), once, 10.0).total,
        200.0
    );
}

/// With no travel the impact IS the landing: `impact` measures exactly
/// as `cast_complete` (100 + 200 + 200 = 500 over 3 s), and the trace
/// has no impact. So does a `defaults.measure` of `impact`, and it moves
/// a travelling action that names no measure of its own.
#[test]
fn without_travel_impact_is_cast_complete() {
    let r = run(&bolt(IMPACT, "", "0", ""), BOLT, 3.0);
    assert_eq!(r.total, 500.0);
    assert!(r.trace.iter().all(|(_, w)| !w.starts_with("impact")));
    let defaults = |s: String| {
        s.replace(
            r#""damage_objective""#,
            r#""defaults": { "measure": "impact" }, "damage_objective""#,
        )
    };
    assert_eq!(
        run(&defaults(bolt("", "", "0", "")), BOLT, 3.0).total,
        500.0
    );
    assert_eq!(
        run(&defaults(bolt("", TRAVEL, "0", "")), BOLT, 3.0).total,
        400.0
    );
}
