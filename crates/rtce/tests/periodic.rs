//! Periodic ticks: `BuffDef::periodic`. While a buff is up it free-casts
//! its tick action every `period` seconds on a clock that starts with
//! the window, runs through refreshes, is never rescaled mid-tick, and
//! stops when the window closes; with `partial` an expiry pays a last
//! tick scaled by the share of a period elapsed. Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! contrast run that changes only the setting under test.
//!
//! The fixture is a one-stat game with a crit event, `hit = dmg × (1 +
//! marked) × crit factor 2` with `dmg = 100`. Crit chance is 0 or 100,
//! so the seeded Monte Carlo runs are deterministic.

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

fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Ticks) {
    run_mode(simdef, rotation, seconds, 0.0, mc(), "tick").unwrap()
}

fn times(ticks: &Ticks) -> Vec<f64> {
    ticks.iter().map(|(t, _, _)| *t).collect()
}

fn damages(ticks: &Ticks) -> Vec<f64> {
    ticks.iter().map(|(_, _, d)| *d).collect()
}

/// `dot` lasts `dur` and ticks `tick` (100 a hit) every `period`, with
/// `partial` as given. Every other action has a 100 s cooldown, so it is
/// cast once, and its cast time places its landing: `apply` (instant)
/// applies `dot`; `reapply_N` (an N s cast; `half` 0.5 s, `late` 5.5 s) applies it again; `haste` (a
/// 1 s cast) applies the 100 s `hasted` buff; `cleanse` (a 3 s cast)
/// removes `dot`. Rules run in order, one cast at a time.
fn dotted(dur: &str, period: &str, partial: bool) -> String {
    format!(
        r#"{{ "actions": {{
            "tick": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "apply": {{ "cast_time": "0", "cooldown": 100.0, "effects": [ {{ "apply_buff": "dot" }} ] }},
            "reapply_half": {{ "cast_time": "0.5", "cooldown": 100.0, "effects": [ {{ "apply_buff": "dot" }} ] }},
            "reapply_3": {{ "cast_time": "3", "cooldown": 100.0, "effects": [ {{ "apply_buff": "dot" }} ] }},
            "reapply_late": {{ "cast_time": "5.5", "cooldown": 100.0, "effects": [ {{ "apply_buff": "dot" }} ] }},
            "reapply_4": {{ "cast_time": "4", "cooldown": 100.0, "effects": [ {{ "apply_buff": "dot" }} ] }},
            "haste": {{ "cast_time": "1", "cooldown": 100.0, "effects": [ {{ "apply_buff": "hasted" }} ] }},
            "cleanse": {{ "cast_time": "3", "cooldown": 100.0, "effects": [ {{ "remove_buff": "dot" }} ] }} }},
          "buffs": {{
            "dot": {{ "duration": {dur},
                      "periodic": {{ "action": "tick", "period": "{period}", "partial": {partial} }} }},
            "hasted": {{ "duration": 100.0 }} }},
          "damage_objective": "hit" }}"#
    )
}

fn rules(extra: &str) -> String {
    format!(r#"{{ "rules": [ {{ "action": "apply" }} {extra} ] }}"#)
}

const APPLY: &str = r#"{ "rules": [ { "action": "apply" } ] }"#;

/// Applied at 0 for 5 s with period 2: ticks at 2 and 4 (200), each
/// naming the buff as what triggered it, and none after the window. With
/// `partial` the expiry at 5 pays half a tick: 250. Contrast no
/// application: no tick.
#[test]
fn a_buff_ticks_every_period_from_its_application() {
    let (r, ticks) = run(&dotted("5.0", "2", false), APPLY, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0]);
    assert_eq!(r.total.total_damage, 200.0);
    assert!(ticks.iter().all(|(_, by, _)| by.as_deref() == Some("dot")));
    let (r, ticks) = run(&dotted("5.0", "2", true), APPLY, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 5.0]);
    assert_eq!(damages(&ticks), [100.0, 100.0, 50.0]);
    assert_eq!(r.total.total_damage, 250.0);
    let (r, ticks) = run(&dotted("5.0", "2", true), r#"{ "rules": [] }"#, 10.0);
    assert!(ticks.is_empty());
    assert_eq!(r.total.total_damage, 0.0);
}

/// A reapplication at 3 (window now 3 → 7) keeps the clock: ticks at 2,
/// 4, 6, then a partial at 7 of (7 − 6) / 2 = 0.5: 350. Contrast without
/// `partial`: 300; and without the reapplication: 2, 4 and a partial at
/// 5 (250).
#[test]
fn a_reapplication_keeps_the_tick_clock() {
    let re = rules(r#", { "action": "reapply_3" }"#);
    let (r, ticks) = run(&dotted("4.0", "2", true), &re, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 6.0, 7.0]);
    assert_eq!(damages(&ticks), [100.0, 100.0, 100.0, 50.0]);
    assert_eq!(r.total.total_damage, 350.0);
    let (r, _) = run(&dotted("4.0", "2", false), &re, 10.0);
    assert_eq!(r.total.total_damage, 300.0);
    let (r, ticks) = run(&dotted("5.0", "2", true), APPLY, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 5.0]);
    assert_eq!(r.total.total_damage, 250.0);
}

/// Haste (from 1) halves the period, but the tick scheduled at 0 for 2
/// is not rescaled: ticks at 2, then every 1 s from each tick (3, 4, 5,
/// 6), and the 6.5 s window's expiry pays (6.5 − 6) / 1 = 0.5: 550.
/// Contrast a period that ignores haste: 2, 4, 6 and a partial of 0.25:
/// 325.
#[test]
fn the_period_is_read_at_each_tick_and_never_rescales_a_pending_one() {
    let haste = rules(r#", { "action": "haste" }"#);
    let (r, ticks) = run(&dotted("6.5", "2 / (1 + buff.hasted)", true), &haste, 10.0);
    assert_eq!(times(&ticks), [2.0, 3.0, 4.0, 5.0, 6.0, 6.5]);
    assert_eq!(r.total.total_damage, 550.0);
    let (r, ticks) = run(&dotted("6.5", "2", true), &haste, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 6.0, 6.5]);
    assert_eq!(r.total.total_damage, 325.0);
}

/// A removal at 3 stops the clock and pays no partial tick: one tick, at
/// 2. A fresh application at 3.5 starts a new clock: ticks at 5.5 and
/// 7.5 (not the old clock's 4), and the expiry at 8.5 pays half: 100 +
/// 250 = 350. Contrast no removal: 2, 4 (reapplied at 4, window 4 → 9),
/// 6, 8, and the partial at 9: 450.
#[test]
fn a_removal_stops_the_clock_without_a_partial_tick() {
    let cleanse = rules(r#", { "action": "cleanse" }"#);
    let (r, ticks) = run(&dotted("5.0", "2", true), &cleanse, 10.0);
    assert_eq!(times(&ticks), [2.0]);
    assert_eq!(r.total.total_damage, 100.0);
    let both = rules(r#", { "action": "cleanse" }, { "action": "reapply_half" }"#);
    let (r, ticks) = run(&dotted("5.0", "2", true), &both, 10.0);
    assert_eq!(times(&ticks), [2.0, 5.5, 7.5, 8.5]);
    assert_eq!(r.total.total_damage, 350.0);
    let re = rules(r#", { "action": "reapply_4" }"#);
    let (r, ticks) = run(&dotted("5.0", "2", true), &re, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 6.0, 8.0, 9.0]);
    assert_eq!(r.total.total_damage, 450.0);
}

/// An expiry stops the clock too: the window 0 → 5 ticks at 2 and 4, and
/// its pending tick at 6 dies with it. A fresh application at 5.5 starts
/// a new clock: 7.5 and 9.5 in a 10 s fight. Contrast no fresh
/// application: 2 and 4 only.
#[test]
fn an_expiry_stops_the_clock() {
    let late = rules(r#", { "action": "reapply_late" }"#);
    let (_, ticks) = run(&dotted("5.0", "2", false), &late, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 7.5, 9.5]);
    let (_, ticks) = run(&dotted("5.0", "2", false), APPLY, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0]);
}

/// The ticks see their own buff up, the partial one included: `dot`
/// marks (×2), so 2 and 4 deal 200 and the partial at 5 deals 100.
/// Contrast an unmarked dot: 250.
#[test]
fn a_tick_sees_its_own_buff_up() {
    let marked = dotted("5.0", "2", true).replace(
        r#""dot": { "duration": 5.0,"#,
        r#""dot": { "duration": 5.0, "conditions": { "marked": 1.0 },"#,
    );
    let (r, ticks) = run(&marked, APPLY, 10.0);
    assert_eq!(damages(&ticks), [200.0, 200.0, 100.0]);
    assert_eq!(r.total.total_damage, 500.0);
    let (r, _) = run(&dotted("5.0", "2", true), APPLY, 10.0);
    assert_eq!(r.total.total_damage, 250.0);
}

/// With `free_cast_procs` a tick rolls its own crit and its hit procs: at
/// crit 100 every tick crits (200) and its `on_crit` proc grants 1 rage
/// a tick (`gem`, a free cast with a gain) — 2 ticks and the partial: 3
/// rage, damage 200 + 200 + 100. Contrast the flag off: no proc, the
/// damage EV-blended at crit 100 (the same 500), no rage.
#[test]
fn a_tick_with_free_cast_procs_rolls_its_hit_procs() {
    let def = |flag: &str| {
        format!(
            r#"{{ "resources": {{ "rage": {{ "max": "10", "regen_per_sec": "0", "initial": "0" }} }},
              "actions": {{
                "tick": {{ "cast_time": "0", {flag} "damage": {{ "stats": {{}} }} }},
                "gem": {{ "cast_time": "0", "gain": {{ "rage": 1.0 }} }},
                "apply": {{ "cast_time": "0", "cooldown": 100.0, "effects": [ {{ "apply_buff": "dot" }} ] }} }},
              "buffs": {{ "dot": {{ "duration": 5.0,
                  "periodic": {{ "action": "tick", "period": "2", "partial": true }} }} }},
              "procs": {{ "shard": {{ "trigger": "on_crit", "chance": "1",
                  "actions": ["tick"], "cast_action": "gem" }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let on = r#""free_cast_procs": true,"#;
    let (r, _) = run_mode(&def(on), APPLY, 10.0, 100.0, mc(), "tick").unwrap();
    assert_eq!(r.total.total_damage, 500.0);
    assert_eq!(r.actions["gem"].casts, 3);
    let (r, _) = run_mode(&def(""), APPLY, 10.0, 100.0, mc(), "tick").unwrap();
    assert_eq!(r.total.total_damage, 500.0);
    assert_eq!(r.actions["gem"].casts, 0);
}

/// Each tick (the partial one too) counts as a cast of its action.
#[test]
fn ticks_count_as_casts_of_their_action() {
    let (r, _) = run(&dotted("5.0", "2", true), APPLY, 10.0);
    assert_eq!(r.actions["tick"].casts, 3);
    let (r, _) = run(&dotted("5.0", "2", false), APPLY, 10.0);
    assert_eq!(r.actions["tick"].casts, 2);
}

/// EV runs the ticks on its one timeline, unsampled: the same 250.
#[test]
fn expected_mode_ticks_too() {
    let (r, _) = run_mode(
        &dotted("5.0", "2", true),
        APPLY,
        10.0,
        0.0,
        sim::Mode::Expected,
        "tick",
    )
    .unwrap();
    assert_eq!(r.total.total_damage, 250.0);
}

/// A period that evaluates to 0 is a run error naming the buff and the
/// instant.
#[test]
fn a_bad_period_is_a_run_error() {
    let e = run_mode(&dotted("5.0", "0", true), APPLY, 10.0, 0.0, mc(), "tick").unwrap_err();
    assert!(
        e.contains("buff `dot` periodic: period") && e.contains("t=0"),
        "{e}"
    );
}

#[test]
fn bad_periodic_buffs_fail_to_compile() {
    let base = dotted("5.0", "2", true);
    let e = try_compile(
        &base.replace(r#""action": "tick""#, r#""action": "nope""#),
        APPLY,
    )
    .unwrap_err();
    assert!(
        e.contains("buff `dot` periodic: unknown action `nope`"),
        "{e}"
    );
    let seg = base.replace(
        r#""tick": { "cast_time": "0", "damage": { "stats": {} } }"#,
        r#""tick": { "segments": [ { "duration": 1.0 } ] }"#,
    );
    let e = try_compile(&seg, APPLY).unwrap_err();
    assert!(
        e.contains("buff `dot` periodic") && e.contains("segmented"),
        "{e}"
    );
    let e = try_compile(
        &base.replace(r#""partial": true"#, r#""partial": true, "parital": 1"#),
        APPLY,
    )
    .unwrap_err();
    assert!(
        e.contains("unknown field `parital` on buff `dot` periodic"),
        "{e}"
    );
    let e = try_compile(
        &base.replace(r#""period": "2""#, r#""period": "2 +""#),
        APPLY,
    )
    .unwrap_err();
    assert!(e.contains("buff `dot` periodic period"), "{e}");
    // A bank buff no effect names (a bank's deposits are its only
    // application).
    let banked = r#"{ "actions": { "tick": { "cast_time": "0", "damage": { "stats": {} } } },
        "buffs": { "dot": { "duration": 5.0, "bank": { "objective": "hit", "period": 1.0 },
                            "periodic": { "action": "tick", "period": "2" } } },
        "damage_objective": "hit" }"#;
    let e = try_compile(banked, r#"{ "rules": [] }"#).unwrap_err();
    assert!(e.contains("buff `dot` periodic: a bank buff"), "{e}");
    let expected = r#"{ "actions": {
            "tick": { "cast_time": "0", "damage": { "stats": {} } },
            "apply": { "cast_time": "0", "effects": [ { "apply_buff": "dot" } ] } },
        "buffs": { "dot": { "duration": 5.0, "ev_uptime": "expected",
                            "periodic": { "action": "tick", "period": "2" } } },
        "damage_objective": "hit" }"#;
    let e = try_compile(expected, APPLY).unwrap_err();
    assert!(
        e.contains("buff `dot` periodic: an `ev_uptime: expected` buff"),
        "{e}"
    );
}

/// `dotted` with `partial` and `last_tick_full`: the expiry's tick is a
/// whole one, as a SimulationCraft channel's last tick at its end.
fn full_last(dur: &str, period: &str) -> String {
    dotted(dur, period, true).replace(
        r#""partial": true"#,
        r#""partial": true, "last_tick_full": true"#,
    )
}

/// `last_tick_full`: 5 s, period 2: ticks at 2 and 4, and the expiry at
/// 5 a whole tick: 300 (contrast `partial` alone, half a tick: 250).
/// Where a tick lands at the expiry (4 s), nothing more: 200. With haste
/// from 1 (period 1 after the tick at 2) over 6.5 s: 2, 3, 4, 5, 6 and a
/// whole tick at 6.5: 600.
#[test]
fn last_tick_full_pays_a_whole_tick_at_the_expiry() {
    let (r, ticks) = run(&full_last("5.0", "2"), APPLY, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0, 5.0]);
    assert_eq!(damages(&ticks), [100.0, 100.0, 100.0]);
    assert_eq!(r.total.total_damage, 300.0);
    let (r, _) = run(&dotted("5.0", "2", true), APPLY, 10.0);
    assert_eq!(r.total.total_damage, 250.0);
    let (r, ticks) = run(&full_last("4.0", "2"), APPLY, 10.0);
    assert_eq!(times(&ticks), [2.0, 4.0]);
    assert_eq!(r.total.total_damage, 200.0);
    let haste = rules(r#", { "action": "haste" }"#);
    let (r, ticks) = run(&full_last("6.5", "2 / (1 + buff.hasted)"), &haste, 10.0);
    assert_eq!(times(&ticks), [2.0, 3.0, 4.0, 5.0, 6.0, 6.5]);
    assert_eq!(r.total.total_damage, 600.0);
}

/// `last_tick_full` without `partial` means nothing: a compile error
/// naming the buff.
#[test]
fn last_tick_full_needs_partial() {
    let def = dotted("5.0", "2", false).replace(
        r#""partial": false"#,
        r#""partial": false, "last_tick_full": true"#,
    );
    let e = try_compile(&def, APPLY).err().unwrap();
    assert!(
        e.contains("buff `dot` periodic: `last_tick_full` needs `partial`"),
        "{e}"
    );
}
