//! `BuffDef::ends_when_empty`: a buff that ends the instant its resource
//! is emptied by a cost or a `spend`, as SimulationCraft's Void
//! Metamorphosis ends when its Fury drain reaches zero. Every pin is
//! hand-derived from the schedule in its comment, with a contrast run
//! that changes only the setting under test.
//!
//! The fixture: one stat (`dmg` = 100), a 1 s GCD, `mana` and `rage`
//! (each capped at 100, starting full, no regen). `go` (instant,
//! cooldown 100) applies `form` (50 s); `strike` (instant) costs mana;
//! `wait` does nothing. `form`'s extras come from each test.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, BuffChange, SimEvent, SimEventKind};
use rtce::simdef::{BuffDef, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"],
             "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

/// A buff's (time, change) records over the run.
type Changes = Vec<(f64, String, BuffChange)>;

fn def(strike_cost: f64, tick: f64, form_extra: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 }},
          "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }},
                          "rage": {{ "max": "100", "regen_per_sec": "0" }} }},
          "actions": {{
            "go": {{ "cast_time": "0", "cooldown": 100, "apply_buff": ["form"] }},
            "strike": {{ "cast_time": "0", "cost": {{ "mana": {strike_cost} }}, "damage": {{}} }},
            "tick": {{ "cast_time": "0",
                      "effects": [ {{ "spend": {{ "resource": "mana", "amount": {tick} }} }} ] }},
            "after": {{ "cast_time": "0", "apply_buff": ["torment"] }},
            "wait": {{ "cast_time": "1" }} }},
          "buffs": {{ "form": {{ "duration": 50 {form_extra} }},
                      "torment": {{ "duration": 10 }} }},
          "damage_objective": "hit" }}"#
    )
}

fn try_run(def: &str, rules: &str, seconds: f64) -> Result<Changes, String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(def).map_err(|e| e.to_string())?;
    let rotation = serde_json::from_str(&format!(r#"{{ "rules": [ {rules} ] }}"#)).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut out = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::BuffChanged { buff, change, .. } = e.kind {
                out.push((e.time, buff.to_string(), change));
            }
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(out)
}

fn run(def: &str, rules: &str, seconds: f64) -> Changes {
    try_run(def, rules, seconds).unwrap()
}

const STRIKES: &str = r#"{ "action": "go" }, { "action": "strike" }, { "action": "wait" }"#;
const WAITS: &str = r#"{ "action": "go" }, { "action": "wait" }"#;
const ON_MANA: &str = r#", "ends_when_empty": "mana""#;

fn ends(changes: &Changes, buff: &str) -> Vec<(f64, BuffChange)> {
    changes
        .iter()
        .filter(|(_, b, c)| b == buff && *c != BuffChange::Applied)
        .map(|(t, _, c)| (*t, *c))
        .collect()
}

/// `form` up at 0; strikes of 50 at 1 (50 left) and 2 (0 left): the
/// second empties mana and ends `form` at 2. Contrast, no
/// `ends_when_empty`: `form` stays up to the 20 s horizon.
#[test]
fn a_cost_that_empties_the_pool_ends_the_buff() {
    let out = run(&def(50.0, 0.0, ON_MANA), STRIKES, 20.0);
    assert_eq!(ends(&out, "form"), [(2.0, BuffChange::Removed)]);
    let out = run(&def(50.0, 0.0, ""), STRIKES, 20.0);
    assert_eq!(ends(&out, "form"), []);
}

/// Strikes of 40 at 1 (60) and 2 (20), then none: mana never reaches 0
/// and `form` stays up.
#[test]
fn a_cost_that_leaves_some_does_not() {
    let out = run(&def(40.0, 0.0, ON_MANA), STRIKES, 20.0);
    assert_eq!(ends(&out, "form"), []);
}

/// `form` ticks every 1 s from 0, each tick spending 30: 70 at 1, 40 at
/// 2, 10 at 3, 0 at 4 (the spend takes the last 10), which ends it at 4
/// and stops its ticks. Contrast: no `ends_when_empty`, still up at 20.
#[test]
fn a_spend_that_empties_the_pool_ends_the_buff() {
    let ticking = r#", "periodic": { "action": "tick", "period": "1" }"#;
    let out = run(
        &def(50.0, 30.0, &format!("{ticking}{ON_MANA}")),
        WAITS,
        20.0,
    );
    assert_eq!(ends(&out, "form"), [(4.0, BuffChange::Removed)]);
    let out = run(&def(50.0, 30.0, ticking), WAITS, 20.0);
    assert_eq!(ends(&out, "form"), []);
}

/// The end is an end: `form`'s `expire_action` (`after`, applying
/// `torment`) is free-cast at 2, when the second strike empties mana.
#[test]
fn the_end_casts_the_expire_action() {
    let extra = format!(r#"{ON_MANA}, "expire_action": "after""#);
    let out = run(&def(50.0, 0.0, &extra), STRIKES, 20.0);
    let torment: Vec<_> = out.iter().filter(|(_, b, _)| b == "torment").collect();
    assert_eq!(torment[0].0, 2.0);
    assert_eq!(torment[0].2, BuffChange::Applied);
}

/// Only its own resource ends it: `form` ends when RAGE empties, and the
/// strikes empty mana — `form` stays up.
#[test]
fn another_resource_emptying_does_not_end_it() {
    let on_rage = r#", "ends_when_empty": "rage""#;
    let out = run(&def(50.0, 0.0, on_rage), STRIKES, 20.0);
    assert_eq!(ends(&out, "form"), []);
}

/// Emptying the pool while the buff is down does nothing (no end, no
/// expire action): `go` is held back until 5, after the strikes at 0
/// and 1 emptied mana.
#[test]
fn an_empty_pool_while_down_ends_nothing() {
    let extra = format!(r#"{ON_MANA}, "expire_action": "after""#);
    let rules =
        r#"{ "action": "strike" }, { "action": "go", "when": "time >= 4" }, { "action": "wait" }"#;
    let out = run(&def(50.0, 0.0, &extra), rules, 20.0);
    assert!(out.iter().all(|(_, b, _)| b != "torment"), "{out:?}");
    assert_eq!(ends(&out, "form"), []);
}

/// Fails closed at compile, naming the buff: an unknown resource, a pool
/// of discrete units, and an `ev_uptime: expected` buff (no window).
#[test]
fn bad_ends_fail_closed() {
    let e = try_run(
        &def(50.0, 0.0, r#", "ends_when_empty": "mnaa""#),
        STRIKES,
        4.0,
    )
    .unwrap_err();
    assert!(
        e.contains("buff `form` ends_when_empty: unknown resource `mnaa`"),
        "{e}"
    );
    let units = def(50.0, 0.0, r#", "ends_when_empty": "rage""#).replace(
        r#""rage": { "max": "100", "regen_per_sec": "0" }"#,
        r#""rage": { "max": "100", "regen_per_sec": "0", "units": { "concurrent": 1 } }"#,
    );
    let e = try_run(&units, STRIKES, 4.0).unwrap_err();
    assert!(
        e.contains("buff `form` ends_when_empty: `rage` is a pool of discrete units"),
        "{e}"
    );
    let expected = def(
        50.0,
        0.0,
        r#", "ends_when_empty": "mana", "ev_uptime": "expected""#,
    );
    let e = try_run(&expected, STRIKES, 4.0).unwrap_err();
    assert!(
        e.contains(
            "buff `form` ends_when_empty: an `ev_uptime: expected` buff has no window to end"
        ),
        "{e}"
    );
}

/// The key parses, defaults to none, and round-trips.
#[test]
fn the_key_parses_and_round_trips() {
    let b: BuffDef =
        serde_json::from_str(r#"{ "duration": 5, "ends_when_empty": "fury" }"#).unwrap();
    assert_eq!(b.ends_when_empty.as_deref(), Some("fury"));
    let back: BuffDef = serde_json::from_str(&serde_json::to_string(&b).unwrap()).unwrap();
    assert_eq!(back, b);
    let b: BuffDef = serde_json::from_str(r#"{ "duration": 5 }"#).unwrap();
    assert_eq!(b.ends_when_empty, None);
    assert!(!serde_json::to_string(&b)
        .unwrap()
        .contains("ends_when_empty"));
}
