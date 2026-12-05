//! Swing timers: `SimDef::swings`. A swing free-casts its action every
//! `period` seconds from `start`, on its own clock, beside the rotation;
//! a change of the period mid-swing rescales the time left. Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! contrast run that changes only the setting under test.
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

const IDLE: &str = r#"{ "rules": [] }"#;

/// A run's report and every cast start as `(time, action, triggered_by)`.
type Casts = Vec<(f64, String, Option<String>)>;

fn run_mode(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    crit: f64,
    mode: sim::Mode,
) -> Result<(sim::SimReport, Casts), String> {
    let (plan, sp) = try_compile(simdef, rotation)?;
    let mut casts = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(crit),
        &scenario(seconds),
        mode,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted {
                action,
                triggered_by,
                ..
            } = e.kind
            {
                casts.push((e.time, action.to_string(), triggered_by.map(str::to_string)));
            }
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((report, casts))
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Casts) {
    run_mode(simdef, rotation, seconds, 0.0, mc()).unwrap()
}

fn times(casts: &Casts, action: &str) -> Vec<f64> {
    casts
        .iter()
        .filter(|(_, a, _)| a == action)
        .map(|(t, _, _)| *t)
        .collect()
}

/// `melee` swings on the `mh` timer with `period` and `start`; it gains
/// 5 rage a swing (rage caps at 10 and starts full). `frenzy` (`frenzy_cast`, a 1 s cast on a 100 s
/// cooldown, applies it for 3 s) doubles the speed when the period reads
/// it.
fn swinging(period: &str, start: &str) -> String {
    format!(
        r#"{{ "resources": {{ "rage": {{ "max": "10", "regen_per_sec": "0" }} }},
          "actions": {{
            "melee": {{ "cast_time": "0", "gain": {{ "rage": 5.0 }},
                       "damage": {{ "stats": {{}} }} }},
            "frenzy_cast": {{ "cast_time": "1", "cooldown": 100.0,
                             "effects": [ {{ "apply_buff": "frenzy" }} ] }},
            "dump": {{ "cast_time": "0", "cost": {{ "rage": 10.0 }} }} }},
          "buffs": {{ "frenzy": {{ "duration": 3.0 }} }},
          "swings": {{ "mh": {{ "action": "melee", "period": "{period}" {start} }} }},
          "damage_objective": "hit" }}"#
    )
}

/// Period 2 from 0 in a 7 s fight: swings at 0, 2, 4, 6 — 4 × 100. The
/// swing names its timer as what triggered it. Contrast `start` 0.5:
/// 0.5, 2.5, 4.5, 6.5, still 4; in a 6.4 s fight only 3 (6.5 is past
/// the horizon).
#[test]
fn a_swing_lands_every_period_from_its_start() {
    let (r, casts) = run(&swinging("2", ""), IDLE, 7.0);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 400.0);
    assert!(casts.iter().all(|(_, _, by)| by.as_deref() == Some("mh")));
    let (_, casts) = run(&swinging("2", r#", "start": 0.5"#), IDLE, 7.0);
    assert_eq!(times(&casts, "melee"), [0.5, 2.5, 4.5, 6.5]);
    let (r, _) = run(&swinging("2", r#", "start": 0.5"#), IDLE, 6.4);
    assert_eq!(r.total.total_damage, 300.0);
}

/// A swing exactly at the horizon lands (the horizon drain): period 2 in
/// a 6 s fight swings at 0, 2, 4 and 6.
#[test]
fn a_swing_at_the_horizon_lands() {
    let (r, _) = run(&swinging("2", ""), IDLE, 6.0);
    assert_eq!(r.total.total_damage, 400.0);
}

/// Frenzy (cast 0 → 1) halves the period for 3 s. The swing at 0 set the
/// next for 2; at 1 the period goes 2 → 1, so the 1 s left becomes 0.5:
/// a swing at 1.5, then 2.5 and 3.5. Frenzy ends at 4 with 0.5 left,
/// which doubles to 1: swings at 5 and 7. A 7.5 s fight: 0, 1.5, 2.5,
/// 3.5, 5, 7. Contrast a period that ignores Frenzy: 0, 2, 4, 6.
#[test]
fn a_period_change_mid_swing_rescales_the_time_left() {
    let frenzy = r#"{ "rules": [ { "action": "frenzy_cast" } ] }"#;
    let (r, casts) = run(&swinging("2 / (1 + buff.frenzy)", ""), frenzy, 7.5);
    assert_eq!(times(&casts, "melee"), [0.0, 1.5, 2.5, 3.5, 5.0, 7.0]);
    assert_eq!(r.total.total_damage, 600.0);
    let (_, casts) = run(&swinging("2", ""), frenzy, 7.5);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0, 6.0]);
}

/// A swing's gain is followed by a decision: `dump` (10 rage) spends the
/// starting 10 at 0, then fires the moment every second swing brings
/// rage back to 10: at 2 and 6. Contrast a swing with no gain: only at 0.
#[test]
fn the_rotation_decides_after_a_swing() {
    let dump = r#"{ "rules": [ { "action": "dump" } ] }"#;
    let (_, casts) = run(&swinging("2", ""), dump, 7.0);
    assert_eq!(times(&casts, "dump"), [0.0, 2.0, 6.0]);
    let no_gain = swinging("2", "").replace(r#""gain": { "rage": 5.0 },"#, "");
    let (_, casts) = run(&no_gain, dump, 7.0);
    assert_eq!(times(&casts, "dump"), [0.0]);
}

/// With `free_cast_procs` a swing rolls its hit procs: at crit 100 each
/// swing crits (200) and its `on_crit` proc marks for 1.5 s, so the next
/// swing (2 s later) is unmarked: 0, 2, 4 → 600, 3 marks. A mark lasting
/// 3 s marks the next swing: 200, 400, 400 = 1000. Contrast the flag
/// off: no proc rolls, damage EV-blended at crit 100 (200 each) = 600,
/// no marks.
#[test]
fn a_swing_with_free_cast_procs_rolls_its_hit_procs() {
    let def = |dur: &str, flag: &str| {
        format!(
            r#"{{ "actions": {{ "melee": {{ "cast_time": "0", {flag}
                     "damage": {{ "stats": {{}} }} }} }},
              "buffs": {{ "mark": {{ "duration": {dur}, "conditions": {{ "marked": 1.0 }} }} }},
              "procs": {{ "wild": {{ "trigger": "on_crit", "chance": "1",
                     "actions": ["melee"], "effects": [ {{ "apply_buff": "mark" }} ] }} }},
              "swings": {{ "mh": {{ "action": "melee", "period": "2" }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let on = r#""free_cast_procs": true,"#;
    let (r, _) = run_mode(&def("1.5", on), IDLE, 5.0, 100.0, mc()).unwrap();
    assert_eq!(r.total.total_damage, 600.0);
    assert_eq!(r.buffs["mark"].uptime, 4.0 / 5.0);
    let (r, _) = run_mode(&def("3.0", on), IDLE, 5.0, 100.0, mc()).unwrap();
    assert_eq!(r.total.total_damage, 1000.0);
    let (r, _) = run_mode(&def("1.5", ""), IDLE, 5.0, 100.0, mc()).unwrap();
    assert_eq!(r.total.total_damage, 600.0);
    assert_eq!(r.buffs["mark"].uptime, 0.0);
}

/// Expected mode runs swings too: two timers, `mh` every 2 s and `oh`
/// every 3 s from 0.5, at crit 50 (EV ×1.5 = 150 a swing). A 6 s fight:
/// mh 0, 2, 4, 6 and oh 0.5, 3.5 — 6 × 150 = 900.
#[test]
fn expected_mode_runs_two_timers() {
    let def = r#"{ "actions": { "melee": { "cast_time": "0", "damage": { "stats": {} } },
                               "melee_oh": { "cast_time": "0", "damage": { "stats": {} } } },
                  "swings": { "mh": { "action": "melee", "period": "2" },
                              "oh": { "action": "melee_oh", "period": "3", "start": 0.5 } },
                  "damage_objective": "hit" }"#;
    let (r, casts) = run_mode(def, IDLE, 6.0, 50.0, sim::Mode::Expected).unwrap();
    assert_eq!(r.total.total_damage, 900.0);
    assert_eq!(times(&casts, "melee_oh"), [0.5, 3.5]);
}

/// Fail closed, naming the swing: an unknown or segmented action, a bad
/// period expression, a negative or non-finite start, an unknown key,
/// and a name a proc already uses (both would name a free cast's
/// trigger).
#[test]
fn bad_swings_fail_to_compile() {
    let err = |def: &str| try_compile(def, IDLE).err().unwrap();
    let base = |swing: &str| {
        format!(
            r#"{{ "actions": {{ "melee": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
                   "combo": {{ "segments": [ {{ "duration": 1.0 }} ] }} }},
              "buffs": {{ "mark": {{ "duration": 1.0 }} }},
              "procs": {{ "mh": {{ "trigger": "on_cast", "chance": "1", "apply_buff": "mark" }} }},
              "swings": {{ {swing} }},
              "damage_objective": "hit" }}"#
        )
    };
    let e = err(&base(r#""a": { "action": "nope", "period": "2" }"#));
    assert!(e.contains("swing `a`: unknown action `nope`"), "{e}");
    let e = err(&base(r#""a": { "action": "combo", "period": "2" }"#));
    assert!(e.contains("swing `a`") && e.contains("segmented"), "{e}");
    let e = err(&base(r#""a": { "action": "melee", "period": "2 +" }"#));
    assert!(e.contains("swing `a` period"), "{e}");
    let e = err(&base(
        r#""a": { "action": "melee", "period": "2", "start": -1.0 }"#,
    ));
    assert!(
        e.contains("swing `a`: `start` must be finite and >= 0"),
        "{e}"
    );
    let e = err(&base(
        r#""a": { "action": "melee", "period": "2", "strat": 1.0 }"#,
    ));
    assert!(e.contains("unknown field `strat` on swing `a`"), "{e}");
    let e = err(&base(r#""mh": { "action": "melee", "period": "2" }"#));
    assert!(e.contains("swing `mh`: a proc is named `mh` too"), "{e}");
}

/// A period that is not finite and > 0 when evaluated is a run error
/// naming the swing and the instant.
#[test]
fn a_bad_period_is_a_run_error() {
    let e = run_mode(
        &swinging("2 - 2 * buff.frenzy", ""),
        r#"{ "rules": [ { "action": "frenzy_cast" } ] }"#,
        5.0,
        0.0,
        mc(),
    )
    .err()
    .unwrap();
    assert!(e.contains("swing `mh`: period") && e.contains("t=1"), "{e}");
}

/// A haste change made BY a rotation decision rescales too: an instant
/// `frenzy_now` (when two swings have landed) applies Frenzy at 2, right
/// after the swing there set the next for 4, so it comes in to 3; then 4
/// (period 1), and 5, where Frenzy ends with nothing left; then 7. A
/// 7.5 s fight: 0, 2, 3, 4, 5, 7. Without the rescale after the decision
/// the swing at 2 keeps its 4: 0, 2, 4, 5, 7.
#[test]
fn a_period_change_from_a_decision_rescales() {
    let def = swinging("2 / (1 + buff.frenzy)", "").replace(
        r#""dump": {"#,
        r#""frenzy_now": { "cast_time": "0", "cooldown": 100.0,
                          "effects": [ { "apply_buff": "frenzy" } ] },
           "dump": {"#,
    );
    let rot = r#"{ "rules": [ { "action": "frenzy_now", "when": "casts.melee >= 2" } ] }"#;
    let (_, casts) = run(&def, rot, 7.5);
    assert_eq!(times(&casts, "frenzy_now"), [2.0]);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 3.0, 4.0, 5.0, 7.0]);
}
