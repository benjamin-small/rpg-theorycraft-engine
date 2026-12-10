//! A `gain` into a pool of discrete recharging units
//! (`ResourceDef::units`): a World of Warcraft death knight's rune
//! refunds (Murderous Efficiency, Runic Empowerment). Each gained unit
//! fills a spent unit still WAITING for a recharge slot if there is one,
//! else the RECHARGING unit with the least progress; the others keep
//! their clocks. Every pin is hand-derived from the schedule in its
//! comment, with a contrast run that changes only the setting under test.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, ResourceChange, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"],
             "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

/// Six runes, three recharging at once, 10 s each. `spend1` costs one,
/// `spend6` six; `gain1` gains `gain` runes at its landing; `wait` does
/// nothing. Every action is a 1 s cast. Returns when each `spend6`
/// started and the rune amounts traced at each gain, or the error.
fn run(
    gain: &str,
    rules: &str,
    secs: f64,
    mode: sim::Mode,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let def = format!(
        r#"{{ "resources": {{ "rune": {{ "max": "6", "regen_per_sec": "0.1",
                                       "units": {{ "concurrent": 3 }} }} }},
          "actions": {{
            "spend1": {{ "cast_time": "1", "cost": {{ "rune": 1.0 }} }},
            "spend6": {{ "cast_time": "1", "cost": {{ "rune": 6.0 }},
                        "damage": {{ "stats": {{}} }} }},
            "gain1": {{ "cast_time": "1", "gain": {{ "rune": {gain} }} }},
            "wait": {{ "cast_time": "1" }} }},
          "damage_objective": "hit" }}"#
    );
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(&def).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(&format!(r#"{{ "rules": [ {rules} ] }}"#)).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {secs} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let mut gains = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action: "spend6", ..
            } => starts.push(e.time),
            SimEventKind::ResourceChanged {
                resource: "rune",
                change: ResourceChange::Gain,
                amount,
                ..
            } => gains.push(amount),
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((starts, gains))
}

const MC: sim::Mode = sim::Mode::MonteCarlo {
    iterations: 1,
    seed: 1,
};

/// One rune spent at 0 (back at 10) and one at 5 (back at 15); the gain
/// lands at 7 with 0.3 and 0.8 of those recharges left, and fills the one
/// with the LEAST progress (the 15): five full, the 10 still running, so
/// `spend6` (wanted from 7) starts at 10. Contrast without the gain: six
/// full only at 15.
const LEAST: &str = r#"{ "action": "spend1", "when": "time < 1" },
    { "action": "spend1", "when": "and(time >= 5, time < 6)" },
    { "action": "gain1", "when": "and(gain_on, and(time >= 6, time < 7))" },
    { "action": "spend6", "when": "time >= 7" },
    { "action": "wait" }"#;

#[test]
fn a_gain_fills_the_recharge_with_the_least_progress() {
    let (starts, gains) = run("1.0", &LEAST.replace("gain_on", "1"), 12.0, MC).unwrap();
    assert_eq!(starts, [10.0]);
    assert_eq!(gains, [5.0]);
    let (starts, gains) = run("1.0", &LEAST.replace("gain_on", "0"), 17.0, MC).unwrap();
    assert_eq!(starts, [15.0]);
    assert!(gains.is_empty());
}

/// Four runes spent at 0, 1, 2, 3: three recharging (back at 10, 11,
/// 12), the fourth waiting for a slot. The gain landing at 5 fills the
/// WAITING unit, so the three clocks run on and six are full at 12:
/// `spend6` starts there. Contrast without the gain: the waiting unit
/// starts at 10 and is back at 20.
const WAITING: &str = r#"{ "action": "spend1", "when": "time < 4" },
    { "action": "gain1", "when": "and(gain_on, and(time >= 4, time < 5))" },
    { "action": "spend6", "when": "time >= 5" },
    { "action": "wait" }"#;

#[test]
fn a_gain_fills_a_waiting_unit_first() {
    let (starts, gains) = run("1.0", &WAITING.replace("gain_on", "1"), 14.0, MC).unwrap();
    assert_eq!(starts, [12.0]);
    assert_eq!(gains, [3.0]);
    let (starts, _) = run("1.0", &WAITING.replace("gain_on", "0"), 22.0, MC).unwrap();
    assert_eq!(starts, [20.0]);
}

/// Two units at once fill the waiting one and then the least-progressed
/// recharge (the 12): four full at 5, then 10 and 11 make six, so
/// `spend6` starts at 11. A gain into a full pool is capped: nothing
/// spent, the amount stays 6.
#[test]
fn a_gain_of_two_fills_two_and_a_full_pool_caps() {
    let (starts, gains) = run("2.0", &WAITING.replace("gain_on", "1"), 14.0, MC).unwrap();
    assert_eq!(starts, [11.0]);
    assert_eq!(gains, [4.0]);
    let full = r#"{ "action": "gain1", "when": "time < 1" }, { "action": "wait" }"#;
    let (_, gains) = run("1.0", full, 3.0, MC).unwrap();
    assert_eq!(gains, [6.0]);
}

/// `overflow.rune` counts the units a gain could not place: one rune
/// spent at 0, a gain of two at 1 fills it and refuses one, so
/// `spend6` (wanted while `overflow.rune > 0.5`) starts at 2. Contrast a
/// gain of one: it fits, the overflow reads 0, and `spend6` never starts.
#[test]
fn overflow_counts_the_units_refused() {
    let rules = r#"{ "action": "spend1", "when": "time < 1" },
        { "action": "gain1", "when": "and(time >= 1, time < 2)" },
        { "action": "spend6", "when": "and(time >= 2, overflow.rune > 0.5)" },
        { "action": "wait" }"#;
    let (starts, gains) = run("2.0", rules, 5.0, MC).unwrap();
    assert_eq!(starts, [2.0]);
    assert_eq!(gains, [6.0]);
    let (starts, _) = run("1.0", rules, 5.0, MC).unwrap();
    assert!(starts.is_empty(), "{starts:?}");
}

/// Expected mode runs the same deterministic schedule.
#[test]
fn expected_mode_matches() {
    let (starts, _) = run(
        "1.0",
        &LEAST.replace("gain_on", "1"),
        12.0,
        sim::Mode::Expected,
    )
    .unwrap();
    assert_eq!(starts, [10.0]);
}

/// A fractional gain into the pool fails at the landing, naming the
/// action, the pool and the instant; a negative one fails as every
/// negative gain does.
#[test]
fn a_fractional_or_negative_gain_fails_closed() {
    let rules = WAITING.replace("gain_on", "1");
    let e = run("0.5", &rules, 14.0, MC).unwrap_err();
    assert!(
        e.contains("gain1") && e.contains("rune") && e.contains("whole"),
        "{e}"
    );
    let e = run("\"0 - 1\"", &rules, 14.0, MC).unwrap_err();
    assert!(
        e.contains("gain1") && e.contains("rune") && e.contains(">= 0"),
        "{e}"
    );
}
