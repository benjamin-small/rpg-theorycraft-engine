//! Proc clocks: the sim words `since_roll.<proc>` and `since_fire.<proc>`,
//! the seconds since a proc's chance was last evaluated for a roll and
//! since it last fired (since the fight's start before the first). What a
//! real-procs-per-minute chance with bad-luck protection reads. Every pin
//! is hand-derived from the schedule in its comment, with a contrast run.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

/// `bolt` and `wait` are 1 s casts. The rotation casts `bolt` while
/// `time < 2 or time >= 4`, else `wait`: bolts land at 1, 2, 5 and 6,
/// waits at 3 and 4, in a 6 s fight. `tick` (on_cast, bolts only)
/// rolls `chance`; `zecho` (on_cast, bolts only, rolled after `tick` by
/// name order) rolls `echo`. Returns
/// each proc's firing times, in `mode`.
fn fires(chance: &str, echo: &str, mode: sim::Mode) -> Result<Vec<(String, f64)>, String> {
    let def = format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }},
            "wait": {{ "cast_time": "1" }} }},
          "buffs": {{ "mark": {{ "duration": 0.5 }} }},
          "procs": {{
            "zecho": {{ "trigger": "on_cast", "chance": "{echo}", "actions": ["bolt"],
                       "apply_buff": "mark" }},
            "tick": {{ "trigger": "on_cast", "chance": "{chance}", "actions": ["bolt"],
                       "apply_buff": "mark" }} }},
          "damage_objective": "hit" }}"#
    );
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(&def).map_err(|e| e.to_string())?;
    let rotation: Rotation = serde_json::from_str(
        r#"{ "rules": [ { "action": "bolt", "when": "or(time < 2, time >= 4)" },
                        { "action": "wait" } ] }"#,
    )
    .unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 1.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 6.0 } ] }"#).unwrap();
    let mut out = Vec::new();
    sim::run_with_events(&plan, &sp, &build, &scenario, mode, 0, |e: SimEvent<'_>| {
        if let SimEventKind::ProcFired { proc, .. } = e.kind {
            out.push((proc.to_string(), e.time));
        }
    })
    .map_err(|e| e.to_string())?;
    Ok(out)
}

fn mc() -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 7,
    }
}

fn times(fired: &[(String, f64)], proc: &str) -> Vec<f64> {
    fired
        .iter()
        .filter(|(p, _)| p == proc)
        .map(|(_, t)| *t)
        .collect()
}

/// `since_roll.tick >= 2`: the rolls are at 1, 2, 5 and 6, reading 1
/// (since the start), 1, 3 and 1, so it fires only at 5.
/// `since_fire.tick >= 2` reads 1, 2 (fires), 3 (fires), 1: 2 and 5.
#[test]
fn since_roll_and_since_fire_read_the_procs_own_clocks() {
    let f = fires("since_roll.tick >= 2", "0", mc()).unwrap();
    assert_eq!(times(&f, "tick"), [5.0]);
    let f = fires("since_fire.tick >= 2", "0", mc()).unwrap();
    assert_eq!(times(&f, "tick"), [2.0, 5.0]);
}

/// A roll that does not fire restarts `since_roll` but not `since_fire`,
/// and both are stamped before the next proc of the same cast rolls.
/// With tick on `since_fire.tick >= 2` (fires at 2 and 5), zecho reading
/// `since_fire.tick == 0` fires exactly with it: 2 and 5. Reading
/// `since_roll.tick == 0` instead, it fires at every bolt: 1, 2, 5, 6.
#[test]
fn a_roll_restarts_only_its_roll_clock() {
    let f = fires("since_fire.tick >= 2", "since_fire.tick == 0", mc()).unwrap();
    assert_eq!(times(&f, "zecho"), [2.0, 5.0]);
    let f = fires("since_fire.tick >= 2", "since_roll.tick == 0", mc()).unwrap();
    assert_eq!(times(&f, "zecho"), [1.0, 2.0, 5.0, 6.0]);
}

/// Expected mode stamps the clocks too: `tick` at chance 0.5 accumulates
/// to a fire every second bolt (2 and 6); zecho on `since_fire.tick >= 3`
/// reads 1 (from the start), 0, 3, 0: fires at 5. Contrast tick at
/// chance 1 (fires at every bolt): zecho always reads 0, never fires.
#[test]
fn expected_mode_keeps_the_clocks() {
    let f = fires("0.5", "since_fire.tick >= 3", sim::Mode::Expected).unwrap();
    assert_eq!(times(&f, "tick"), [2.0, 6.0]);
    assert_eq!(times(&f, "zecho"), [5.0]);
    let f = fires("1", "since_fire.tick >= 3", sim::Mode::Expected).unwrap();
    assert_eq!(times(&f, "zecho"), Vec::<f64>::new());
}

/// Expected mode stamps the roll clock: `since_roll.tick >= 2` reads 1,
/// 1, 3, 1 at the bolts, so the accumulator reaches 1 only at 5.
#[test]
fn expected_mode_stamps_the_roll_clock() {
    let f = fires("since_roll.tick >= 2", "0", sim::Mode::Expected).unwrap();
    assert_eq!(times(&f, "tick"), [5.0]);
}

/// An unknown proc is an unknown identifier.
#[test]
fn an_unknown_proc_clock_fails_to_compile() {
    let e = fires("since_fire.nope >= 2", "0", mc()).unwrap_err();
    assert!(e.contains("since_fire.nope"), "{e}");
}
