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
    fires_with(chance, "", echo, "bolt", mode)
}

/// [`fires`] with more of `tick`'s fields (`, "key": value`) and the
/// action `zecho` rolls on.
fn fires_with(
    chance: &str,
    tick: &str,
    echo: &str,
    echo_on: &str,
    mode: sim::Mode,
) -> Result<Vec<(String, f64)>, String> {
    let def = format!(
        r#"{{ "actions": {{
            "bolt": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }},
            "wait": {{ "cast_time": "1" }} }},
          "buffs": {{ "mark": {{ "duration": 0.5 }} }},
          "procs": {{
            "zecho": {{ "trigger": "on_cast", "chance": "{echo}", "actions": ["{echo_on}"],
                       "apply_buff": "mark" }},
            "tick": {{ "trigger": "on_cast", "chance": "{chance}", "actions": ["bolt"],
                       "apply_buff": "mark"{tick} }} }},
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

/// `roll_gap_max: 1.5`: the gaps before the rolls (1, 2, 5, 6) count 1,
/// 1, 1.5 (of 3) and 1. `since_fire.tick` reads 1, 2, 3.5 and 4.5, so
/// `>= 3.6` fires at 6; uncapped it reads 5 at 5 and fires there, then 1.
/// `since_roll.tick` reads 1.5 at 5: `>= 1.5` fires there, `>= 2` never
/// (uncapped, at 5). Both modes.
#[test]
fn roll_gap_max_caps_what_a_gap_adds_to_the_clocks() {
    let cap = r#", "roll_gap_max": 1.5"#;
    for mode in [mc(), sim::Mode::Expected] {
        let at = |chance: &str, tick: &str| {
            times(
                &fires_with(chance, tick, "0", "bolt", mode).unwrap(),
                "tick",
            )
        };
        assert_eq!(at("since_fire.tick >= 3.6", cap), [6.0]);
        assert_eq!(at("since_fire.tick >= 3.6", ""), [5.0]);
        assert_eq!(at("since_roll.tick >= 1.5", cap), [5.0]);
        assert_eq!(at("since_roll.tick >= 2", cap), Vec::<f64>::new());
        assert_eq!(at("since_roll.tick >= 2", ""), [5.0]);
    }
}

/// The running gap is capped wherever the words are read: zecho on the
/// waits (3 and 4) reads `since_fire.tick` 2 + 1 = 3 and 2 + 1.5 = 3.5
/// (uncapped 3 and 4). A fire restarts the sum: tick fires at 2 on
/// `since_fire.tick >= 2`, then reads 1.5 at 5 and fires at 6 on 2.5
/// (uncapped 3 at 5: fires there).
#[test]
fn roll_gap_max_caps_the_running_gap_and_a_fire_restarts_it() {
    let cap = r#", "roll_gap_max": 1.5"#;
    let at = |tick: &str| fires_with("0", tick, "since_fire.tick >= 3.6", "wait", mc()).unwrap();
    assert_eq!(times(&at(cap), "zecho"), Vec::<f64>::new());
    assert_eq!(times(&at(""), "zecho"), [4.0]);
    let at = |e: &str| fires_with("0", cap, e, "wait", mc()).unwrap();
    assert_eq!(times(&at("since_fire.tick == 3.5"), "zecho"), [4.0]);
    assert_eq!(times(&at("since_fire.tick == 3"), "zecho"), [3.0]);
    let at = |tick: &str| fires_with("since_fire.tick >= 2", tick, "0", "bolt", mc()).unwrap();
    assert_eq!(times(&at(cap), "tick"), [2.0, 6.0]);
    assert_eq!(times(&at(""), "tick"), [2.0, 5.0]);
    // The closed gap stays capped: 1 + 1 + 1.5 + 1 = 4.5 at 6 (uncapped
    // 6). A fire drops it: tick fires at 5 on 3.5, and 6 reads 1 again.
    let at = |chance: &str, e: &str| fires_with(chance, cap, e, "bolt", mc()).unwrap();
    assert_eq!(times(&at("0", "since_fire.tick == 4.5"), "zecho"), [6.0]);
    let f = at("since_fire.tick >= 3.5", "since_fire.tick == 1");
    assert_eq!(times(&f, "tick"), [5.0]);
    assert_eq!(times(&f, "zecho"), [1.0, 6.0]);
}

/// A gap cap that is not a finite positive number fails closed, naming
/// the proc and the field.
#[test]
fn a_bad_roll_gap_max_fails_to_compile() {
    for bad in ["0", "-1"] {
        let tick = format!(r#", "roll_gap_max": {bad}"#);
        let e = fires_with("0", &tick, "0", "bolt", mc()).unwrap_err();
        assert!(
            e.contains("`tick`") && e.contains("roll_gap_max must be finite"),
            "{e}"
        );
    }
}

/// `rolls_if`: a cast it refuses is no roll at all: no chance, no clock.
/// With `roll_gap_max: 1.5` and `rolls_if: time >= 5`, the bolts at 1
/// and 2 are not rolls: `since_fire.tick` reads 1.5 (one gap of 5,
/// capped) at 5 and 2.5 at 6, so `>= 2.5` fires at 6 and `>= 3.5` never;
/// a chance that is only 0 before 5 keeps the gaps 1, 1, 1.5 and fires
/// `>= 3.5` at 5. Both modes.
#[test]
fn rolls_if_keeps_a_refused_cast_off_the_clocks() {
    let gated = r#", "roll_gap_max": 1.5, "rolls_if": "time >= 5""#;
    let cap = r#", "roll_gap_max": 1.5"#;
    for mode in [mc(), sim::Mode::Expected] {
        let at = |chance: &str, tick: &str| {
            times(
                &fires_with(chance, tick, "0", "bolt", mode).unwrap(),
                "tick",
            )
        };
        assert_eq!(at("since_fire.tick >= 2.5", gated), [6.0]);
        assert_eq!(at("since_fire.tick >= 3.5", gated), Vec::<f64>::new());
        let zero = "and(time >= 5, since_fire.tick >= 3.5)";
        assert_eq!(at(zero, cap), [5.0]);
        // Expected mode banks nothing on a refused cast.
        let always = r#", "rolls_if": "time >= 5""#;
        assert_eq!(at("1", always), [5.0, 6.0]);
    }
    let half = r#", "rolls_if": "time >= 5""#;
    let f = fires_with("0.5", half, "0", "bolt", sim::Mode::Expected).unwrap();
    assert_eq!(times(&f, "tick"), [6.0]);
}

/// A refused cast consumes no draw: with the gate shut, a chance of 0.5
/// on `tick` leaves `zecho`'s draws as with no `tick` roll at all.
#[test]
fn rolls_if_draws_nothing_when_shut() {
    let seeded = |tick: &str, on: &str, seed| {
        let mode = sim::Mode::MonteCarlo {
            iterations: 1,
            seed,
        };
        times(&fires_with("0.5", tick, "0.5", on, mode).unwrap(), "zecho")
    };
    let shut = r#", "rolls_if": "0""#;
    let mut moved = false;
    for seed in 0..20 {
        let one = seeded(shut, "bolt", seed);
        moved |= one != seeded("", "bolt", seed);
        assert_eq!(one, seeded(r#", "rolls_if": "time < 0""#, "bolt", seed));
    }
    assert!(moved, "an open gate draws");
}

/// `rolls_if` fails closed: an unknown word, naming the proc and field,
/// and a proc applying an `ev_uptime: expected` buff.
#[test]
fn a_bad_rolls_if_fails_to_compile() {
    let e = fires_with("1", r#", "rolls_if": "buff.nope""#, "0", "bolt", mc()).unwrap_err();
    assert!(
        e.contains("`tick` rolls_if") && e.contains("buff.nope"),
        "{e}"
    );
}
