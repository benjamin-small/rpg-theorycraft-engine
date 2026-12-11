//! A proc that cannot roll on a cast whose sampled events fired one it
//! names: `ProcDef::unless`. An `on_hit` proc with `"unless": ["miss"]`
//! rolls only on landed hits.
//!
//! The fixture is a one-stat game, `hit = dmg × crit 2 × miss 0` with
//! `dmg = 100`; its `crit` is `unless` miss. `bolt` is a 1 s cast; `land`
//! (`on_hit`, unless miss), `any` (`on_hit`), `mark` (`on_crit`, unless
//! miss) and `graze` (`on_non_crit`, unless miss) are chance-1 procs
//! counted in `proc_counts`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimReport};
use rtce::simdef::{Rotation, SimDef};

const GAME: &str = r#"{ "stats": ["dmg", "crit_chance", "miss_chance"],
     "events": {
       "crit": { "chance": "crit_chance / 100", "factor": "2", "unless": ["miss"] },
       "miss": { "chance": "miss_chance / 100", "factor": "0" } },
     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors", "branched": true } ],
     "objectives": ["hit"] }"#;

fn simdef(procs: &str, bolt_extra: &str) -> SimDef {
    simdef_damage(procs, "{}", bolt_extra)
}

fn simdef_damage(procs: &str, damage: &str, bolt_extra: &str) -> SimDef {
    serde_json::from_str(&format!(
        r#"{{ "actions": {{ "bolt": {{ "cast_time": "1", "damage": {damage} {bolt_extra} }} }},
             "buffs": {{ "b": {{ "duration": 1.0 }} }},
             "procs": {{ {procs} }},
             "damage_objective": "hit" }}"#
    ))
    .unwrap()
}

const PROCS: &str = r#"
    "land": { "trigger": "on_hit", "chance": "1", "apply_buff": "b", "unless": ["miss"] },
    "any": { "trigger": "on_hit", "chance": "1", "apply_buff": "b" },
    "mark": { "trigger": "on_crit", "chance": "1", "apply_buff": "b", "unless": ["miss"] },
    "graze": { "trigger": "on_non_crit", "chance": "1", "apply_buff": "b", "unless": ["miss"] }"#;

fn run_with(
    sd: &SimDef,
    crit: f64,
    miss: f64,
    seconds: f64,
    mode: sim::Mode,
) -> Result<SimReport, String> {
    run_game(
        GAME,
        sd,
        &format!(r#""crit_chance": {crit}, "miss_chance": {miss}"#),
        seconds,
        mode,
    )
}

fn run_game(
    game: &str,
    sd: &SimDef,
    stats: &str,
    seconds: f64,
    mode: sim::Mode,
) -> Result<SimReport, String> {
    let plan = plan::compile(&serde_json::from_str::<GameDef>(game).unwrap()).unwrap();
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "bolt" } ] }"#).unwrap();
    let sp = sim::compile(&plan, sd, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState =
        serde_json::from_str(&format!(r#"{{ "stats": {{ "dmg": 100.0, {stats} }} }}"#)).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    sim::run(&plan, &sp, &build, &scenario, mode).map_err(|e| e.to_string())
}

fn run(crit: f64, miss: f64, seconds: f64, mode: sim::Mode) -> SimReport {
    run_with(&simdef(PROCS, ""), crit, miss, seconds, mode).unwrap()
}

fn mc(iterations: u32) -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations,
        seed: 7,
    }
}

fn fires(r: &SimReport, procs: [&str; 4]) -> [u64; 4] {
    procs.map(|p| r.proc_counts.get(p).copied().unwrap_or(0))
}

const ALL: [&str; 4] = ["land", "any", "mark", "graze"];

/// Miss 100, 4 s: four bolts, every one missed. `any` fires on each;
/// `land`, `mark` and `graze` on none (a missed bolt is neither a landed
/// crit nor a landed non-crit).
#[test]
fn a_missed_hit_rolls_no_unless_proc() {
    let r = run(50.0, 100.0, 4.0, mc(1));
    assert_eq!(r.total.total_damage, 0.0);
    assert_eq!(fires(&r, ALL), [0, 4, 0, 0]);
}

/// Miss 0: nothing is excluded, so every bolt rolls every proc: crit 100
/// gives four `mark`s, crit 0 four `graze`s.
#[test]
fn a_landed_hit_rolls_as_before() {
    let r = run(100.0, 0.0, 4.0, mc(1));
    assert_eq!(fires(&r, ALL), [4, 4, 4, 0]);
    let r = run(0.0, 0.0, 4.0, mc(1));
    assert_eq!(fires(&r, ALL), [4, 4, 0, 4]);
}

/// Expected value, crit 50, miss 50, 8 s. A bolt lands with chance 0.5:
/// `land` banks 0.5 a bolt, 4 fires. It crits with 0.5 × 0.5 = 0.25
/// (`mark`, 2), and lands without critting with 0.5 − 0.25 = 0.25
/// (`graze`, 2). `any` fires on all 8.
#[test]
fn expected_value_weighs_the_exclusion() {
    let r = run(50.0, 50.0, 8.0, sim::Mode::Expected);
    assert_eq!(fires(&r, ALL), [4, 8, 2, 2]);
}

/// Monte Carlo agrees: crit 50, miss 50, 2000 iterations of 100 bolts.
/// Half land (`land` 50), a quarter crit (`mark` 25), a quarter land
/// without critting (`graze` 25).
#[test]
fn monte_carlo_matches_the_expected_rate() {
    let r = run(50.0, 50.0, 100.0, mc(2000));
    assert_eq!(fires(&r, ALL), [50, 100, 25, 25]);
}

/// A travelling bolt rolls its hit procs at impact, against the mask it
/// sampled at its landing: still none on a miss.
#[test]
fn a_travelling_miss_rolls_no_unless_proc_at_impact() {
    let sd = simdef(PROCS, r#", "travel": 0.5"#);
    let r = run_with(&sd, 50.0, 100.0, 4.5, mc(1)).unwrap();
    assert_eq!(fires(&r, ALL), [0, 4, 0, 0]);
}

fn compile_err(procs: &str) -> String {
    run_with(&simdef(procs, ""), 0.0, 0.0, 1.0, sim::Mode::Expected)
        .err()
        .unwrap()
}

/// Fail closed at compile: an unknown event; an event with an `unless`
/// of its own (its rate would depend on others); a trigger that is not a
/// hit (`on_cast` has no sampled events).
#[test]
fn bad_unless_fails_closed() {
    let e = compile_err(
        r#""p": { "trigger": "on_hit", "chance": "1", "apply_buff": "b", "unless": ["mis"] }"#,
    );
    assert!(e.contains("proc `p` unless: unknown event `mis`"), "{e}");
    let e = compile_err(
        r#""p": { "trigger": "on_hit", "chance": "1", "apply_buff": "b", "unless": ["crit"] }"#,
    );
    assert!(
        e.contains("proc `p` unless: event `crit` has an `unless` of its own"),
        "{e}"
    );
    let e = compile_err(
        r#""p": { "trigger": "on_cast", "chance": "1", "apply_buff": "b", "unless": ["miss"] }"#,
    );
    assert!(
        e.contains("proc `p` unless: needs a hit trigger (on_hit, on_crit, on_non_crit)"),
        "{e}"
    );
}

/// Expected value of an `on_crit` proc whose named event is not the
/// crit's own exclusion: crit 100 (`unless` miss), miss 50, block 50, 8 s.
/// `mark` (`on_crit`, unless block) weighs 1 × (1 − 0.5) × (1 − 0.5) =
/// 0.25 a bolt — the crit's own `miss` and the proc's `block` both — so
/// 2 fires; Monte Carlo agrees over 2000 fights of 100 bolts (25).
#[test]
fn on_crit_weighs_the_crit_s_own_exclusion_too() {
    let game = r#"{ "stats": ["dmg", "c", "m", "bl"],
         "events": {
           "crit": { "chance": "c / 100", "factor": "2", "unless": ["miss"] },
           "miss": { "chance": "m / 100", "factor": "0" },
           "block": { "chance": "bl / 100", "factor": "0.5" } },
         "pipeline": [ { "name": "hit", "expr": "dmg * event_factors", "branched": true } ],
         "objectives": ["hit"] }"#;
    let sd = simdef(
        r#""mark": { "trigger": "on_crit", "chance": "1", "apply_buff": "b", "unless": ["block"] }"#,
        "",
    );
    let stats = r#""c": 100.0, "m": 50.0, "bl": 50.0"#;
    let r = run_game(game, &sd, stats, 8.0, sim::Mode::Expected).unwrap();
    assert_eq!(r.proc_counts["mark"], 2);
    let r = run_game(game, &sd, stats, 100.0, mc(2000)).unwrap();
    assert_eq!(r.proc_counts["mark"], 25);
}

/// Fail closed at run time: a bolt of two hits sampled apart
/// (`crit_rolls: "per_hit"`) keeps no one outcome to exclude, in either
/// mode.
#[test]
fn hits_sampled_apart_fail_closed() {
    let sd = simdef_damage(
        PROCS,
        r#"{ "stats": { "hits_per_use": 2 } }"#,
        r#", "crit_rolls": "per_hit""#,
    );
    for mode in [mc(1), sim::Mode::Expected] {
        let e = run_with(&sd, 50.0, 50.0, 2.0, mode).err().unwrap();
        assert!(
            e.contains("proc `land` has an `unless`, but `bolt` at t=1 samples its hits apart"),
            "{e}"
        );
    }
}
