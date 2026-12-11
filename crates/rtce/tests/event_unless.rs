//! An event that cannot fire with another: `EventDef::unless`. A swing's
//! crit is rolled only when it lands, so a `crit` with
//! `"unless": ["miss"]` never fires on a missed hit, and `on_crit` never
//! sees one.
//!
//! The fixture is a one-stat game, `hit = dmg × crit 2 × miss 0` with
//! `dmg = 100`. `bolt` is a 1 s cast; `mark` (`on_crit`) and `graze`
//! (`on_non_crit`) are chance-1 procs counted in `proc_counts`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimReport};
use rtce::simdef::{Rotation, SimDef};

fn game(crit_extra: &str) -> GameDef {
    serde_json::from_str(&format!(
        r#"{{ "stats": ["dmg", "crit_chance", "miss_chance"],
             "events": {{
               "crit": {{ "chance": "crit_chance / 100", "factor": "2" {crit_extra} }},
               "miss": {{ "chance": "miss_chance / 100", "factor": "0" }} }},
             "pipeline": [ {{ "name": "hit", "expr": "dmg * event_factors",
                             "branched": true }} ],
             "objectives": ["hit"] }}"#
    ))
    .unwrap()
}

const UNLESS: &str = r#", "unless": ["miss"]"#;

const SIMDEF: &str = r#"{ "actions": { "bolt": { "cast_time": "1", "damage": {} } },
    "buffs": { "b": { "duration": 1.0 } },
    "procs": {
      "mark": { "trigger": "on_crit", "chance": "1", "apply_buff": "b" },
      "graze": { "trigger": "on_non_crit", "chance": "1", "apply_buff": "b" } },
    "damage_objective": "hit" }"#;

fn run(crit_extra: &str, crit: f64, miss: f64, seconds: f64, mode: sim::Mode) -> SimReport {
    let plan = plan::compile(&game(crit_extra)).unwrap();
    let simdef: SimDef = serde_json::from_str(SIMDEF).unwrap();
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "bolt" } ] }"#).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).unwrap();
    let build: BuildState = serde_json::from_str(&format!(
        r#"{{ "stats": {{ "dmg": 100.0, "crit_chance": {crit}, "miss_chance": {miss} }} }}"#
    ))
    .unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    sim::run(&plan, &sp, &build, &scenario, mode).unwrap()
}

fn mc(iterations: u32) -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations,
        seed: 7,
    }
}

fn fires(r: &SimReport, proc: &str) -> u64 {
    r.proc_counts.get(proc).copied().unwrap_or(0)
}

/// Crit 100, miss 100, 4 s: four bolts, every one missed (0 damage). With
/// `unless` no bolt crits, so `mark` never fires and `graze` fires four
/// times. Contrast, without it: the crit rolls apart from the miss, so
/// `mark` fires on all four missed bolts.
#[test]
fn a_missed_hit_never_crits() {
    let r = run(UNLESS, 100.0, 100.0, 4.0, mc(1));
    assert_eq!(r.total.total_damage, 0.0);
    assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (0, 4));
    let r = run("", 100.0, 100.0, 4.0, mc(1));
    assert_eq!(r.total.total_damage, 0.0);
    assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (4, 0));
}

/// Crit 100, miss 0, 4 s: nothing excludes the crit, so `unless` changes
/// nothing: four crits of 200 and four `mark`s, either way.
#[test]
fn a_landed_hit_crits_as_before() {
    for extra in [UNLESS, ""] {
        let r = run(extra, 100.0, 0.0, 4.0, mc(1));
        assert_eq!(r.total.total_damage, 800.0);
        assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (4, 0));
    }
}

/// `unless` draws the excluded event's uniform all the same, so where the
/// excluding event never fires the Monte Carlo stream is unchanged: crit
/// 50, miss 0, 200 iterations of 30 s give the same report.
#[test]
fn the_draw_stream_is_unchanged() {
    let with = run(UNLESS, 50.0, 0.0, 30.0, mc(200));
    let without = run("", 50.0, 0.0, 30.0, mc(200));
    assert_eq!(
        serde_json::to_string(&with).unwrap(),
        serde_json::to_string(&without).unwrap()
    );
}

/// Expected value, crit 50, miss 50, 8 s: a bolt crits with chance
/// 0.5 × (1 − 0.5) = 0.25, so `mark` banks 0.25 a bolt and fires 2 times
/// in 8, `graze` 6. Contrast, without `unless`: 0.5, so 4 and 4. The
/// damage is the same either way, 100 × 0.5 × (0.5 × 2 + 0.5) = 75 a
/// bolt, 600: a missed crit dealt nothing.
#[test]
fn expected_value_weighs_the_exclusion() {
    let r = run(UNLESS, 50.0, 50.0, 8.0, sim::Mode::Expected);
    assert_eq!(r.total.total_damage, 600.0);
    assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (2, 6));
    let r = run("", 50.0, 50.0, 8.0, sim::Mode::Expected);
    assert_eq!(r.total.total_damage, 600.0);
    assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (4, 4));
}

/// Monte Carlo agrees with expected value: crit 50, miss 50, 2000
/// iterations of 100 bolts. `mark` fires on a quarter of them, a mean of
/// 25 a fight (`proc_counts` rounds the mean; its standard error is
/// 0.1); without `unless`, on half, 50.
#[test]
fn monte_carlo_matches_the_expected_rate() {
    let r = run(UNLESS, 50.0, 50.0, 100.0, mc(2000));
    assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (25, 75));
    let r = run("", 50.0, 50.0, 100.0, mc(2000));
    assert_eq!((fires(&r, "mark"), fires(&r, "graze")), (50, 50));
}

fn compile_err(events: &str) -> String {
    let def: GameDef = serde_json::from_str(&format!(
        r#"{{ "stats": ["c"], "events": {events},
             "pipeline": [ {{ "name": "hit", "expr": "event_factors", "branched": true }} ],
             "objectives": ["hit"] }}"#
    ))
    .unwrap();
    plan::compile(&def).err().unwrap().to_string()
}

/// Fail closed: an unknown event, the event itself, and a chain (the
/// named event has an `unless` of its own).
#[test]
fn bad_unless_fails_closed() {
    let e = compile_err(
        r#"{ "crit": { "chance": "c", "factor": "2", "unless": ["mis"] },
             "miss": { "chance": "c", "factor": "0" } }"#,
    );
    assert!(
        e.contains("event `crit` unless: unknown event `mis`"),
        "{e}"
    );
    let e = compile_err(r#"{ "crit": { "chance": "c", "factor": "2", "unless": ["crit"] } }"#);
    assert!(e.contains("event `crit` unless: names itself"), "{e}");
    let e = compile_err(
        r#"{ "a": { "chance": "c", "factor": "2", "unless": ["b"] },
             "b": { "chance": "c", "factor": "2", "unless": ["c2"] },
             "c2": { "chance": "c", "factor": "2" } }"#,
    );
    assert!(
        e.contains("event `a` unless: event `b` has an `unless` of its own"),
        "{e}"
    );
}
