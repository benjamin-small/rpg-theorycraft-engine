//! A pool of discrete recharging units: `ResourceDef::units`. A World
//! of Warcraft death knight's six runes, of which at most three recharge
//! at once, each on its own clock. Every pin is hand-derived from the
//! schedule in its comment, with a contrast run that changes only the
//! setting under test.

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

/// The rune pool (`units` given verbatim, `extra` appended to the pool),
/// `spend2` (1 s cast, 2 runes, at cast start) and `fast` (1 s cast, 100 s
/// cooldown, a buff doubling the recharge rate when it lands), the rules
/// as given. The times each `spend*` starts, in a `secs` fight, and the
/// rune amounts traced at the casts' cost payments.
fn run(
    units: &str,
    extra: &str,
    rules: &str,
    secs: f64,
    mode: sim::Mode,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let def = format!(
        r#"{{ "resources": {{ "rune": {{ "max": "6", "regen_per_sec": "0.1 * (1 + buff.fast)"
                                       {units} {extra} }},
                              "rp": {{ "max": "100", "regen_per_sec": "0" }} }},
          "actions": {{
            "spend2": {{ "cast_time": "1", "cost": {{ "rune": 2.0 }},
                        "damage": {{ "stats": {{}} }} }},
            "spend1": {{ "cast_time": "1", "cost": {{ "rune": "0.5" }},
                        "damage": {{ "stats": {{}} }} }},
            "fast": {{ "cast_time": "1", "cooldown": 100.0, "apply_buff": ["fast"] }} }},
          "buffs": {{ "fast": {{ "duration": 100.0 }} }},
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
    let mut amounts = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted { action, .. } if action.starts_with("spend") => {
                starts.push(e.time)
            }
            SimEventKind::ResourceChanged {
                resource: "rune",
                change: ResourceChange::Cost,
                amount,
                ..
            } => amounts.push(amount),
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((starts, amounts))
}

const MC: sim::Mode = sim::Mode::MonteCarlo {
    iterations: 1,
    seed: 1,
};
const SPEND2: &str = r#"{ "action": "spend2" }"#;
const THREE: &str = r#", "units": { "concurrent": 3 }"#;

fn spends(units: &str, rules: &str, secs: f64) -> Vec<f64> {
    run(units, "", rules, secs, MC).unwrap().0
}

/// Three at a time, 10 s each. (amount, recharge ends, waiting):
/// 0 spend (4, [10, 10], 0); 1 spend (2, [10, 10, 11], 1); 2 spend
/// (0, [10, 10, 11], 3); the two at 10 land together, two waiting start:
/// 10 spend (0, [11, 20, 20], 3); 11 (1, [20, 20, 21], 2); 20 (3, [21,
/// 30, 30], 0) spend (1, ..., 2); 21 (2) spend. Contrast six at a time:
/// the third pair is back at 12, not 20, so 10, 11, 12, then 20, 21, 22.
#[test]
fn spent_units_recharge_on_their_own_clocks_three_at_a_time() {
    assert_eq!(
        spends(THREE, SPEND2, 25.0),
        [0.0, 1.0, 2.0, 10.0, 20.0, 21.0]
    );
    assert_eq!(
        spends(r#", "units": { "concurrent": 6 }"#, SPEND2, 25.0),
        [0.0, 1.0, 2.0, 10.0, 11.0, 12.0, 20.0, 21.0, 22.0]
    );
}

/// The sim word reads the full units only: traced after each payment 4,
/// 2, 0, 0 (at 10: two back, two spent), 1 (at 20: three back, two
/// spent), 0 (at 21: one back, two spent).
#[test]
fn the_sim_word_reads_the_full_units() {
    let (_, amounts) = run(THREE, "", SPEND2, 25.0, MC).unwrap();
    assert_eq!(amounts, [4.0, 2.0, 0.0, 0.0, 1.0, 0.0]);
}

/// A rate change rescales what is left of each recharge: `fast` lands at
/// 4 (cast 3 → 4) and doubles the rate. Left then: 6, 6, 7 s at the old
/// rate, 3, 3, 3.5 s at the new: two back at 7, spend; one at 7.5. Contrast
/// without `fast`'s rule: the pair is back at 10.
#[test]
fn a_rate_change_rescales_the_time_left() {
    let rules = r#"{ "action": "spend2" }, { "action": "fast" }"#;
    assert_eq!(spends(THREE, rules, 7.5), [0.0, 1.0, 2.0, 7.0]);
    assert_eq!(spends(THREE, SPEND2, 9.5), [0.0, 1.0, 2.0]);
}

/// `initial: "1"`: five missing, three recharging from the start (back at
/// 10), two waiting (start at 10, back at 20). 0 can't (1 rune); 10 (4)
/// spend (2, [20, 20, 20], 1 waiting); 11 spend (0); nothing more before
/// 20. Contrast all five recharging at once: six at 10, so a third spend
/// at 12, inside the 15 s fight.
#[test]
fn a_pool_starting_short_recharges_three_at_once() {
    let (starts, _) = run(THREE, r#", "initial": "1""#, SPEND2, 15.0, MC).unwrap();
    assert_eq!(starts, [10.0, 11.0]);
    let (starts, _) = run(
        r#", "units": { "concurrent": 6 }"#,
        r#", "initial": "1""#,
        SPEND2,
        15.0,
        MC,
    )
    .unwrap();
    assert_eq!(starts, [10.0, 11.0, 12.0]);
}

/// Expected mode runs the same deterministic schedule.
#[test]
fn expected_mode_matches() {
    let (starts, _) = run(THREE, "", SPEND2, 25.0, sim::Mode::Expected).unwrap();
    assert_eq!(starts, [0.0, 1.0, 2.0, 10.0, 20.0, 21.0]);
}

/// Fail closed, naming the resource: no concurrency; a fractional cap or
/// initial amount; a fractional cost (run); a gain into the pool
/// (compile); an unknown key in `units`.
#[test]
fn bad_units_fail_closed() {
    let e = run(r#", "units": { "concurrent": 0 }"#, "", SPEND2, 5.0, MC).unwrap_err();
    assert!(
        e.contains("resource `rune` units") && e.contains("concurrent"),
        "{e}"
    );
    let e = run(
        r#", "units": { "concurrent": 3, "speed": 2 }"#,
        "",
        SPEND2,
        5.0,
        MC,
    )
    .unwrap_err();
    assert!(e.contains("speed"), "{e}");
    let e = run(THREE, r#", "initial": "1.5""#, SPEND2, 5.0, MC).unwrap_err();
    assert!(e.contains("resource `rune`") && e.contains("whole"), "{e}");
    let e = run(THREE, "", r#"{ "action": "spend1" }"#, 5.0, MC).unwrap_err();
    assert!(e.contains("rune") && e.contains("whole"), "{e}");
}

/// A gain into a unit pool has no defined unit to fill: a compile error
/// naming the action and the pool. So does a fractional cap.
#[test]
fn a_gain_or_fractional_cap_fails_at_compile() {
    let compile = |res: &str, gain: &str| -> String {
        let def = format!(
            r#"{{ "resources": {{ "rune": {{ "max": "{res}", "regen_per_sec": "0.1",
                                           "units": {{ "concurrent": 3 }} }} }},
              "actions": {{ "a": {{ "cast_time": "1" {gain} }} }},
              "damage_objective": "hit" }}"#
        );
        let plan = plan::compile(&game()).unwrap();
        let simdef: SimDef = serde_json::from_str(&def).unwrap();
        let rotation: Rotation =
            serde_json::from_str(r#"{ "rules": [ { "action": "a" } ] }"#).unwrap();
        let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 1.0 } }"#).unwrap();
        let scenario: Scenario =
            serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 3.0 } ] }"#).unwrap();
        match sim::compile(&plan, &simdef, &rotation) {
            Err(e) => e.to_string(),
            Ok(sp) => sim::run(&plan, &sp, &build, &scenario, MC)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default(),
        }
    };
    let e = compile("6", r#", "gain": { "rune": 1.0 }"#);
    assert!(
        e.contains("action `a`") && e.contains("unit pool `rune`"),
        "{e}"
    );
    let e = compile("5.5", "");
    assert!(e.contains("resource `rune`") && e.contains("whole"), "{e}");
    assert_eq!(compile("6", ""), "");
}

/// Capped while every unit is full: one spend at 0 (two recharging, back
/// at 10), then nothing: capped 10 → 25, 15 s of a 25 s fight. Contrast a
/// spend at 0 and 1: the fourth unit waits for a slot until 10 and is
/// back at 20, capped 5 s.
#[test]
fn a_full_pool_counts_as_capped() {
    let capped = |until: &str| -> f64 {
        let def = r#"{ "resources": { "rune": { "max": "6", "regen_per_sec": "0.1",
                                              "units": { "concurrent": 3 } } },
          "actions": { "spend2": { "cast_time": "1", "cost": { "rune": 2.0 },
                                   "damage": { "stats": {} } } },
          "damage_objective": "hit" }"#;
        let plan = plan::compile(&game()).unwrap();
        let simdef: SimDef = serde_json::from_str(def).unwrap();
        let rotation: Rotation = serde_json::from_str(&format!(
            r#"{{ "rules": [ {{ "action": "spend2", "when": "time < {until}" }} ] }}"#
        ))
        .unwrap();
        let sp = sim::compile(&plan, &simdef, &rotation).unwrap();
        let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 1.0 } }"#).unwrap();
        let scenario: Scenario =
            serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 25.0 } ] }"#).unwrap();
        let rep = sim::run(&plan, &sp, &build, &scenario, MC).unwrap();
        rep.resources["rune"].time_capped
    };
    assert!((capped("0.5") - 15.0).abs() < 1e-9, "{}", capped("0.5"));
    assert!((capped("1.5") - 5.0).abs() < 1e-9, "{}", capped("1.5"));
}
