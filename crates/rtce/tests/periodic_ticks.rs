//! A per-instance periodic clock with a tick budget:
//! `PeriodicDef::ticks` and `PeriodicDef::last_action`. A pet that casts
//! a fixed number of times and leaves (SimulationCraft's Wild Imp: six
//! Fel Firebolts, dismissed at the sixth, a Demonic Core chance as it
//! goes). Every pin is hand-derived from the schedule in its comment,
//! with a contrast run that changes only the setting under test.
//!
//! The fixture is a one-stat game with a crit event, `hit = dmg × (1 +
//! marked) × crit factor 2` with `dmg = 100`. Crit chance is 0, so the
//! seeded Monte Carlo runs are deterministic.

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

/// A tick as `(time, triggered_by, damage)`.
type Ticks = Vec<(f64, Option<String>, f64)>;

/// A run's report and every landing of `action` as `(time,
/// triggered_by, damage)`.
fn run_mode(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    crit: f64,
    mode: sim::Mode,
    action: &str,
) -> Result<(sim::SimReport, Ticks), String> {
    let (plan, sp) = try_compile(simdef, rotation)?;
    let mut started: Vec<(u64, f64, Option<String>)> = Vec::new();
    let mut ticks = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(crit),
        &scenario(seconds),
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action: a,
                cast_id,
                triggered_by,
                ..
            } if a == action => {
                started.push((cast_id, e.time, triggered_by.map(str::to_string)));
            }
            SimEventKind::CastLanded {
                cast_id, damage, ..
            } => {
                if let Some((_, t, by)) = started.iter().find(|(id, _, _)| *id == cast_id) {
                    ticks.push((*t, by.clone(), damage.unwrap_or(0.0)));
                }
            }
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((report, ticks))
}

fn times(ticks: &Ticks) -> Vec<f64> {
    ticks.iter().map(|(t, _, _)| *t).collect()
}

/// `pet` (`duration` s) ticks `tick` (100) every 2 s, per instance,
/// `partial`, with `extra` added to its periodic block. `fade` hits for
/// 1000 (a `dmg` overlay), `bye` for 50: the pet's `expire_action`.
/// `summon` (instant) applies it at 0, `summon_1` (a 1 s cast) at 1.
fn pets(duration: f64, extra: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "tick": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "fade": {{ "cast_time": "0", "damage": {{ "stats": {{ "dmg": 1000 }} }} }},
            "bye": {{ "cast_time": "0", "damage": {{ "stats": {{ "dmg": 50 }} }} }},
            "summon": {{ "cast_time": "0", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }},
            "summon_1": {{ "cast_time": "1", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }} }},
          "buffs": {{
            "pet": {{ "duration": {duration}, "on_reapply": "add_independent", "max_stacks": 5,
                      "expire_action": "bye",
                      "periodic": {{ "action": "tick", "period": "2", "partial": true,
                                     "per_instance": true{extra} }} }} }},
          "damage_objective": "hit" }}"#
    )
}

const ONE: &str = r#"{ "rules": [ { "action": "summon" } ] }"#;
const TWO: &str = r#"{ "rules": [ { "action": "summon" }, { "action": "summon_1" } ] }"#;

fn uptime(r: &sim::SimReport) -> f64 {
    r.buffs["pet"].uptime
}

/// Three ticks then gone: 2, 4, 6 (300), the pet's last instance ending
/// at 6 casts `bye` (50): 350, up 6 of 20 s. Contrast (no budget): 2, 4,
/// ..., 20 over the 40 s window, cut by the 20 s fight: 1000, no `bye`.
#[test]
fn an_instance_ends_at_its_last_tick() {
    let (r, ticks) =
        run_mode(&pets(40.0, r#", "ticks": 3"#), ONE, 20.0, 0.0, mc(), "tick").unwrap();
    assert_eq!(times(&ticks), [2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 350.0);
    assert!((uptime(&r) - 0.3).abs() < 1e-12, "{}", uptime(&r));
    let (r, ticks) = run_mode(&pets(40.0, ""), ONE, 20.0, 0.0, mc(), "tick").unwrap();
    assert_eq!(ticks.len(), 10);
    assert_eq!(r.total.total_damage, 1000.0);
}

/// The last tick casts `last_action` in its place: tick at 2 and 4
/// (200), `fade` at 6 (1000), `bye` at 6 (50): 1250.
#[test]
fn the_last_tick_casts_last_action() {
    let extra = r#", "ticks": 3, "last_action": "fade""#;
    let (r, ticks) = run_mode(&pets(40.0, extra), ONE, 20.0, 0.0, mc(), "tick").unwrap();
    assert_eq!(times(&ticks), [2.0, 4.0]);
    let (_, fades) = run_mode(&pets(40.0, extra), ONE, 20.0, 0.0, mc(), "fade").unwrap();
    assert_eq!(times(&fades), [6.0]);
    assert_eq!(r.total.total_damage, 1250.0);
}

/// Each instance counts its own ticks: A (from 0) 2, 4; B (from 1) 3,
/// 5. A ends at 4 with B up (no `bye`), B at 5, the last: `bye` once.
/// 400 + 50; up 0 to 5 of 20 s.
#[test]
fn each_instance_counts_its_own() {
    let (r, ticks) =
        run_mode(&pets(40.0, r#", "ticks": 2"#), TWO, 20.0, 0.0, mc(), "tick").unwrap();
    assert_eq!(times(&ticks), [2.0, 3.0, 4.0, 5.0]);
    let (_, byes) = run_mode(&pets(40.0, r#", "ticks": 2"#), TWO, 20.0, 0.0, mc(), "bye").unwrap();
    assert_eq!(times(&byes), [5.0]);
    assert_eq!(r.total.total_damage, 450.0);
    assert!((uptime(&r) - 0.25).abs() < 1e-12, "{}", uptime(&r));
}

/// An expiry before the budget ends the instance as before, with its
/// partial tick: 5 s window, ticks 10: 2, 4, half at 5 (250) and `bye`:
/// 300.
#[test]
fn an_expiry_first_still_pays_its_partial() {
    let (r, ticks) =
        run_mode(&pets(5.0, r#", "ticks": 10"#), ONE, 20.0, 0.0, mc(), "tick").unwrap();
    assert_eq!(times(&ticks), [2.0, 4.0, 5.0]);
    assert_eq!(r.total.total_damage, 300.0);
}

/// Expected mode runs the same budget: 1250.
#[test]
fn expected_mode_matches() {
    let extra = r#", "ticks": 3, "last_action": "fade""#;
    let (r, _) = run_mode(
        &pets(40.0, extra),
        ONE,
        20.0,
        0.0,
        sim::Mode::Expected,
        "tick",
    )
    .unwrap();
    assert_eq!(r.total.total_damage, 1250.0);
}

/// Fail closed at compile, naming the buff: a budget without
/// `per_instance`, a zero budget, `last_action` without a budget, and an
/// unknown `last_action`.
#[test]
fn a_bad_budget_fails_closed() {
    let shared = pets(40.0, r#", "ticks": 3"#)
        .replace(r#""per_instance": true"#, r#""per_instance": false"#);
    let e = try_compile(&shared, ONE).unwrap_err();
    assert!(
        e.contains("buff `pet` periodic") && e.contains("`ticks` needs `per_instance`"),
        "{e}"
    );
    let e = try_compile(&pets(40.0, r#", "ticks": 0"#), ONE).unwrap_err();
    assert!(
        e.contains("buff `pet` periodic") && e.contains("`ticks` must be at least 1"),
        "{e}"
    );
    let e = try_compile(&pets(40.0, r#", "last_action": "fade""#), ONE).unwrap_err();
    assert!(
        e.contains("buff `pet` periodic") && e.contains("`last_action` needs `ticks`"),
        "{e}"
    );
    let e = try_compile(&pets(40.0, r#", "ticks": 3, "last_action": "nope""#), ONE).unwrap_err();
    assert!(
        e.contains("buff `pet` periodic") && e.contains("unknown action `nope`"),
        "{e}"
    );
}

/// Review: an expiry at the instant the budget's last tick is due still
/// casts `last_action`. A 6 s window, ticks 3: tick at 2 and 4 (200),
/// `fade` at 6 (1000), `bye` (50): 1250, as with a 40 s window. Both
/// with `partial` and without.
#[test]
fn an_expiry_on_the_last_tick_still_casts_last_action() {
    let extra = r#", "ticks": 3, "last_action": "fade""#;
    for partial in [true, false] {
        let def =
            pets(6.0, extra).replace(r#""partial": true"#, &format!(r#""partial": {partial}"#));
        let (r, ticks) = run_mode(&def, ONE, 20.0, 0.0, mc(), "tick").unwrap();
        assert_eq!(times(&ticks), [2.0, 4.0], "partial {partial}");
        let (_, fades) = run_mode(&def, ONE, 20.0, 0.0, mc(), "fade").unwrap();
        assert_eq!(times(&fades), [6.0], "partial {partial}");
        assert_eq!(r.total.total_damage, 1250.0, "partial {partial}");
    }
}

/// Review: a budget end whose `expire_action` summons the buff again
/// with `first: 0` re-ends at the same instant without end: the run
/// fails closed, naming the buff and the instant. Contrast: `first: 1`
/// resummons a second later, 1 tick (100) + `bye` (50) a second: 20 s
/// of them, 3000.
#[test]
fn a_same_instant_resummon_loop_fails_closed() {
    let def = |first: &str| {
        pets(40.0, &format!(r#", "ticks": 1, "first": "{first}""#)).replace(
            r#""bye": { "cast_time": "0", "damage": { "stats": { "dmg": 50 } } }"#,
            r#""bye": { "cast_time": "0", "damage": { "stats": { "dmg": 50 } }, "effects": [ { "apply_buff": "pet" } ] }"#,
        )
    };
    assert_eq!(def("0").matches(r#"{ "apply_buff": "pet" }"#).count(), 3);
    let e = run_mode(&def("0"), ONE, 20.0, 0.0, mc(), "tick").unwrap_err();
    assert!(
        e.contains("buff `pet`") && e.contains("same instant"),
        "{e}"
    );
    let (r, _) = run_mode(&def("1"), ONE, 20.0, 0.0, mc(), "tick").unwrap();
    assert_eq!(r.total.total_damage, 3000.0);
}
