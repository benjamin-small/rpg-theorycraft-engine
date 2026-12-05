//! Free casts that roll their hit procs: `ActionDef::free_cast_procs`.
//! Every pin is hand-derived from the schedule in its comment, and each
//! comes with a contrast run (the flag off) that changes only the
//! setting under test.
//!
//! The fixture is a one-stat game with a crit event, `hit = dmg × (1 +
//! marked) × crit factor 2` with `dmg = 100`, where the `marked`
//! condition is driven by the `mark` buff. Crit chance is 0 or 100, so
//! the seeded Monte Carlo runs are deterministic.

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

fn try_compile(simdef: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "bolt" } ] }"#).unwrap();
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

/// A seeded Monte Carlo run: the total damage and every proc firing as
/// `(time, proc)`.
fn run(simdef: &str, crit: f64, seconds: f64) -> (f64, Vec<(f64, String)>) {
    let (plan, sp) = try_compile(simdef).unwrap();
    let mut fired = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(crit),
        &scenario(seconds),
        mc(),
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::ProcFired { proc, .. } = e.kind {
                fired.push((e.time, proc.to_string()));
            }
        },
    )
    .unwrap();
    (report.total.total_damage, fired)
}

/// `bolt` (1 s cast) fires `comet` through `effect` on every landing.
/// `comet` (`free_cast_procs` = `flag`) is the only action `mark_proc`
/// (`trigger`, applies the 10 s `mark`) considers.
fn simdef(effect: &str, flag: bool, trigger: &str, mark_effects: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "1", "damage": {{}} }},
            "comet": {{ "cast_time": "0", "damage": {{}}, "free_cast_procs": {flag} }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }} }},
          "procs": {{
            "fall": {{ "trigger": "on_cast", "chance": "1", "actions": ["bolt"],
                       "effects": [ {effect} ] }},
            "mark_proc": {{ "trigger": "{trigger}", "chance": "1", "actions": ["comet"],
                            "effects": [ {mark_effects} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

const CAST: &str = r#"{ "cast_action": "comet" }"#;
const MARK: &str = r#"{ "apply_buff": "mark" }"#;

/// Crit 100, 3 s: bolt lands at 1 (crit, unmarked: 200), its comet at 1
/// crits (200) and, rolling `on_crit`, marks; bolts at 2 and 3 and their
/// comets crit marked (400 each). 200 + 200 + 4 × 400 = 2000, the mark
/// fired at 1, 2 and 3. Contrast, the flag off: the comet rolls nothing,
/// nothing marks: 6 × 200 = 1200.
#[test]
fn a_flagged_free_cast_rolls_on_crit_against_its_own_crit() {
    let (total, fired) = run(&simdef(CAST, true, "on_crit", MARK), 100.0, 3.0);
    assert_eq!(total, 2000.0);
    let marks: Vec<f64> = fired
        .iter()
        .filter(|(_, p)| p == "mark_proc")
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(marks, [1.0, 2.0, 3.0]);
    let (off, fired) = run(&simdef(CAST, false, "on_crit", MARK), 100.0, 3.0);
    assert_eq!(off, 1200.0);
    assert!(fired.iter().all(|(_, p)| p != "mark_proc"));
}

/// Crit 0: the comet's sampled outcome is a non-crit, so `on_crit` never
/// fires (3 × 2 × 100 = 600) and `on_non_crit` does: the first bolt and
/// comet deal 100 each unmarked, then four marked hits of 200: 1000.
/// `on_hit` fires on a non-crit too: 1000. Contrast, the flag off: 600
/// for both.
#[test]
fn a_flagged_free_cast_rolls_on_non_crit_and_on_hit() {
    let crit = run(&simdef(CAST, true, "on_crit", MARK), 0.0, 3.0).0;
    assert_eq!(crit, 600.0);
    for trigger in ["on_non_crit", "on_hit"] {
        let (total, _) = run(&simdef(CAST, true, trigger, MARK), 0.0, 3.0);
        assert_eq!(total, 1000.0, "{trigger}");
        let (off, _) = run(&simdef(CAST, false, trigger, MARK), 0.0, 3.0);
        assert_eq!(off, 600.0, "{trigger}");
    }
}

/// A delayed free cast rolls at its landing. Crit 100, `after` 0.5, 3 s:
/// bolt at 1 (200), its comet at 1.5 (200, marks), bolt at 2 (400),
/// comet at 2.5 (400), bolt at 3 (400); the third comet would land at
/// 3.5, past the horizon. 1600, the mark fired at 1.5 and 2.5. Contrast,
/// the flag off: 5 × 200 = 1000.
#[test]
fn a_flagged_delayed_cast_rolls_at_its_landing() {
    let delayed = r#"{ "delayed_cast": { "action": "comet", "after": 0.5 } }"#;
    let (total, fired) = run(&simdef(delayed, true, "on_crit", MARK), 100.0, 3.0);
    assert_eq!(total, 1600.0);
    let marks: Vec<f64> = fired
        .iter()
        .filter(|(_, p)| p == "mark_proc")
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(marks, [1.5, 2.5]);
    let (off, _) = run(&simdef(delayed, false, "on_crit", MARK), 100.0, 3.0);
    assert_eq!(off, 1000.0);
}

/// Fail closed on a free-cast CYCLE: a hit proc that considers a flagged
/// action and casts it again (now or delayed), whether it names the
/// action or considers every one; and Mode::Expected refuses the flag.
#[test]
fn a_free_cast_cycle_fails_and_expected_mode_refuses_the_flag() {
    for effect in [
        CAST,
        r#"{ "delayed_cast": { "action": "comet", "after": 1 } }"#,
    ] {
        let e = try_compile(&simdef(CAST, true, "on_crit", effect)).unwrap_err();
        assert!(
            e.contains("free-cast cycle: `comet` -> proc `mark_proc` -> `comet`"),
            "{e}"
        );
    }
    let every = simdef(CAST, true, "on_hit", MARK).replace(r#""actions": ["comet"],"#, "");
    let every = every.replace(MARK, CAST);
    let e = try_compile(&every).unwrap_err();
    assert!(
        e.contains("free-cast cycle: `comet` -> proc `mark_proc` -> `comet`"),
        "{e}"
    );
    // Not a hit trigger: an on_cast proc that casts is fine.
    let (plan, sp) = try_compile(&simdef(CAST, true, "on_cast", MARK)).unwrap();
    let e = sim::run(&plan, &sp, &build(0.0), &scenario(3.0), sim::Mode::Expected).unwrap_err();
    assert!(
        e.what
            .contains("action `comet` has `free_cast_procs`, which Mode::Expected does not model"),
        "{}",
        e.what
    );
}

/// `bolt` (1 s) casts `comet` (flagged) at each landing; `shatter`
/// (on_crit, considers `comet`) casts `shard` with `shard_effect`;
/// `shard` has `free_cast_procs` = `shard_flag`, and `splinter` (on_hit,
/// considers `shard`) has `splinter_effects`.
fn chain(shatter: &str, shard_flag: bool, splinter: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "1", "damage": {{}} }},
            "comet": {{ "cast_time": "0", "damage": {{}}, "free_cast_procs": true }},
            "shard": {{ "cast_time": "0", "damage": {{}}, "free_cast_procs": {shard_flag} }},
            "dust": {{ "cast_time": "0", "damage": {{}} }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }} }},
          "procs": {{
            "fall": {{ "trigger": "on_cast", "chance": "1", "actions": ["bolt"],
                       "effects": [ {CAST} ] }},
            "shatter": {{ "trigger": "on_crit", "chance": "1", "actions": ["comet"],
                          "effects": [ {shatter} ] }},
            "splinter": {{ "trigger": "on_hit", "chance": "1", "actions": ["shard"],
                           "effects": [ {splinter} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

const SHARD: &str = r#"{ "cast_action": "shard" }"#;

/// An acyclic chain runs: a free cast's hit proc free-casts another. Crit
/// 100, 2 s: bolts land at 1 and 2 (200 each), each comet crits (200) and
/// its `shatter` casts a shard (200; unflagged, EV-blended at crit 100):
/// 6 × 200 = 1200, shatter fired at 1 and 2. Contrast crit 0: no shatter,
/// bolt + comet at 100 each = 400. A delayed shard (0.5 s) lands at 1.5
/// only (2.5 is past the horizon): 5 × 200 = 1000.
#[test]
fn an_acyclic_chain_of_free_casts_runs() {
    let (total, fired) = run(&chain(SHARD, false, MARK), 100.0, 2.0);
    assert_eq!(total, 1200.0);
    let shatters: Vec<f64> = fired
        .iter()
        .filter(|(_, p)| p == "shatter")
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(shatters, [1.0, 2.0]);
    let (total, _) = run(&chain(SHARD, false, MARK), 0.0, 2.0);
    assert_eq!(total, 400.0);
    let delayed = r#"{ "delayed_cast": { "action": "shard", "after": 0.5 } }"#;
    let (total, _) = run(&chain(delayed, false, MARK), 100.0, 2.0);
    assert_eq!(total, 1000.0);
}

/// Three deep: a flagged shard's `splinter` casts `dust` (200 at crit
/// 100): 1200 + 2 × 200 = 1600. Making `splinter` cast `comet` instead
/// closes the cycle comet -> shatter -> shard -> splinter -> comet: a
/// compile error naming it.
#[test]
fn a_longer_chain_runs_and_its_cycle_fails() {
    let (total, _) = run(
        &chain(SHARD, true, r#"{ "cast_action": "dust" }"#),
        100.0,
        2.0,
    );
    assert_eq!(total, 1600.0);
    let e = try_compile(&chain(SHARD, true, CAST)).unwrap_err();
    assert!(
        e.contains(
            "free-cast cycle: `comet` -> proc `shatter` -> `shard` -> proc `splinter` -> `comet`"
        ),
        "{e}"
    );
}
