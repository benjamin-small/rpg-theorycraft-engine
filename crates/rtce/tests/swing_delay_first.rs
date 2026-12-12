//! `SwingDef::delay_first`: a swing whose clock starts at `start`
//! without swinging, its first swing one period (read then) later and
//! rescaled like any pending swing — SimulationCraft's auto attack in
//! every fight after the first (SimC black box: Retribution's first
//! Crusading Strike at 1.705 s, not 0). The fixture is `tests/swing.rs`'s.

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

/// Period 2, `delay_first`, a 7 s fight: no swing at 0; swings at 2, 4
/// and 6 (300). Contrast, without it: 0, 2, 4, 6 (400). With `start`
/// 0.5 the clock starts there: 2.5, 4.5, 6.5.
#[test]
fn the_first_swing_comes_one_period_after_the_start() {
    let (r, casts) = run(&swinging("2", r#", "delay_first": true"#), IDLE, 7.0);
    assert_eq!(times(&casts, "melee"), [2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 300.0);
    let (r, casts) = run(&swinging("2", ""), IDLE, 7.0);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 400.0);
    let (_, casts) = run(
        &swinging("2", r#", "start": 0.5, "delay_first": true"#),
        IDLE,
        7.0,
    );
    assert_eq!(times(&casts, "melee"), [2.5, 4.5, 6.5]);
}

/// The pending first swing rescales: its period (2) is read at 0;
/// Frenzy (cast 0 → 1) halves it at 1 with 1 s left → 0.5, so the
/// first swing lands at 1.5, then 2.5, 3.5; Frenzy ends at 4 with 0.5
/// left → 1: 5 and 7. Contrast, a literal `start: 2` (no rescale before
/// the first swing): the first lands at 2.
#[test]
fn the_pending_first_swing_rescales() {
    let frenzy = r#"{ "rules": [ { "action": "frenzy_cast" } ] }"#;
    let (_, casts) = run(
        &swinging("2 / (1 + buff.frenzy)", r#", "delay_first": true"#),
        frenzy,
        7.5,
    );
    assert_eq!(times(&casts, "melee"), [1.5, 2.5, 3.5, 5.0, 7.0]);
    let (_, casts) = run(
        &swinging("2 / (1 + buff.frenzy)", r#", "start": 2"#),
        frenzy,
        7.5,
    );
    assert_eq!(times(&casts, "melee")[0], 2.0);
}

/// The clock's start casts nothing, so it rolls no replacement: with a
/// sure replacement every swing is `kick`, at 2, 4 and 6 only. Contrast,
/// without `delay_first`: also at 0.
#[test]
fn the_start_rolls_no_replacement() {
    let with = |extra: &str| {
        swinging("2", extra).replace(
            r#""dump": {"#,
            r#""kick": { "cast_time": "0", "damage": { "stats": {} } }, "dump": {"#,
        )
    };
    let rep = r#", "replace": { "action": "kick", "chance": "1" }"#;
    let (_, casts) = run(&with(&format!(r#"{rep}, "delay_first": true"#)), IDLE, 7.0);
    assert_eq!(times(&casts, "kick"), [2.0, 4.0, 6.0]);
    assert!(times(&casts, "melee").is_empty());
    let (_, casts) = run(&with(rep), IDLE, 7.0);
    assert_eq!(times(&casts, "kick"), [0.0, 2.0, 4.0, 6.0]);
}

/// Fail-closed: `delay_first` on a buff-gated swing is a compile error
/// naming the swing and the key (a gate restarts the clock at every
/// buff-up; which of those starts would delay is not modeled).
/// Contrast: the same gated swing without it compiles.
#[test]
fn delay_first_on_a_gated_swing_fails_closed() {
    let gated = |extra: &str| swinging("2", &format!(r#", "buff": "frenzy"{extra}"#));
    let e = try_compile(&gated(r#", "delay_first": true"#), IDLE).unwrap_err();
    assert!(e.contains("mh") && e.contains("delay_first"), "got: {e}");
    try_compile(&gated(""), IDLE).unwrap();
}

/// `delay_first` defaults to `false` and serializes only when set.
#[test]
fn delay_first_defaults_off_and_serializes_only_when_set() {
    let w: rtce::simdef::SwingDef =
        serde_json::from_str(r#"{ "action": "melee", "period": 2 }"#).unwrap();
    assert!(!w.delay_first);
    assert!(serde_json::to_value(&w)
        .unwrap()
        .get("delay_first")
        .is_none());
    let d: rtce::simdef::SwingDef =
        serde_json::from_str(r#"{ "action": "melee", "period": 2, "delay_first": true }"#).unwrap();
    assert!(d.delay_first);
    assert_eq!(serde_json::to_value(&d).unwrap()["delay_first"], true);
}

/// Starting a delayed clock is not a decision point: with `start` 0.5,
/// `dump` (gated on `time >= 0.5`, false at the pull, no wake) waits for
/// the first swing at 2.5. Contrast, without `delay_first`: the swing
/// at 0.5 is a decision, so `dump` goes then.
#[test]
fn starting_a_delayed_clock_decides_nothing() {
    let rot = r#"{ "rules": [ { "action": "dump", "when": "time >= 0.5" } ] }"#;
    let (_, casts) = run(
        &swinging("2", r#", "start": 0.5, "delay_first": true"#),
        rot,
        3.0,
    );
    assert_eq!(times(&casts, "dump"), [2.5]);
    let (_, casts) = run(&swinging("2", r#", "start": 0.5"#), rot, 3.0);
    assert_eq!(times(&casts, "dump"), [0.5]);
}
