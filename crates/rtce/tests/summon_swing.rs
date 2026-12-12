//! Buff-gated swing timers: `SwingDef::buff`, a summoned pet's melee.
//! The swing is idle until its buff goes up, lands `start` seconds after
//! that, then every `period` while the buff stays up, and stops when it
//! falls. Every pin is hand-derived from the schedule in its comment,
//! and each comes with a contrast run that changes only the setting
//! under test.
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

/// `summon` (a `cast` s cast on a `cd` s cooldown) applies `beast` for
/// `dur` s; `melee` (100 a hit) swings on the `pet` timer, gated by
/// `beast` when `gate` is set.
fn summoning(cast: &str, cd: &str, dur: &str, gate: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "melee": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "summon": {{ "cast_time": "{cast}", "cooldown": {cd},
                         "effects": [ {{ "apply_buff": "beast" }} ] }},
            "haste_up": {{ "cast_time": "0", "cooldown": 100.0,
                           "effects": [ {{ "apply_buff": "frenzy" }} ] }} }},
          "buffs": {{ "beast": {{ "duration": {dur} }}, "frenzy": {{ "duration": 100.0 }} }},
          "swings": {{ "pet": {{ "action": "melee", "period": "2 / (1 + buff.frenzy)" {gate} }} }},
          "damage_objective": "hit" }}"#
    )
}

const SUMMON: &str = r#"{ "rules": [ { "action": "summon" } ] }"#;

/// A 1 s `summon` puts `beast` up at 1 for 5 s (to 6): swings at 1
/// (the summon instant), 3 and 5 in a 7 s fight — 300. Contrast the
/// same swing ungated: 0, 2, 4, 6 — 400.
#[test]
fn a_gated_swing_runs_only_while_its_buff_is_up() {
    let (r, casts) = run(
        &summoning("1", "100.0", "5.0", r#", "buff": "beast""#),
        SUMMON,
        7.0,
    );
    assert_eq!(times(&casts, "melee"), [1.0, 3.0, 5.0]);
    assert_eq!(r.total.total_damage, 300.0);
    assert!(casts
        .iter()
        .filter(|(_, a, _)| a == "melee")
        .all(|(_, _, by)| by.as_deref() == Some("pet")));
    let (r, casts) = run(&summoning("1", "100.0", "5.0", ""), SUMMON, 7.0);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 400.0);
}

/// `start` counts from the buff going up: 0.5 → 1.5, 3.5, 5.5.
#[test]
fn start_counts_from_the_buff_going_up() {
    let def = summoning("1", "100.0", "5.0", r#", "buff": "beast", "start": 0.5"#);
    let (_, casts) = run(&def, SUMMON, 7.0);
    assert_eq!(times(&casts, "melee"), [1.5, 3.5, 5.5]);
}

/// A buff applied by the pull's own decision opens the gate at the pull:
/// an instant `summon` at 0 (up to 5) swings at 0, 2 and 4, and with
/// `start` 0.5 at 0.5, 2.5 and 4.5. (The gate was only checked at the
/// first event after the pull, here the buff's fall at 5: no swing.)
#[test]
fn a_gate_opened_by_the_pulls_decision_starts_the_clock_there() {
    let def = summoning("0", "100.0", "5.0", r#", "buff": "beast""#);
    let (_, casts) = run(&def, SUMMON, 7.0);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0]);
    let def = summoning("0", "100.0", "5.0", r#", "buff": "beast", "start": 0.5"#);
    let (_, casts) = run(&def, SUMMON, 7.0);
    assert_eq!(times(&casts, "melee"), [0.5, 2.5, 4.5]);
}

/// A `push` cast the same decision starts right after the buff pushes the
/// gate's first swing: an instant `summon` at 0 (up to 5), then `slam`
/// (1 s, every 100 s) at 0: the swing due at 0 lands at 1, then 3.
/// Contrast, `slam` holding nothing: 0, 2, 4.
#[test]
fn a_push_cast_in_the_buffs_own_decision_pushes_the_first_swing() {
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "slam" } ] }"#;
    let def = |hold: &str| {
        summoning("0", "100.0", "5.0", r#", "buff": "beast""#).replace(
            r#""haste_up":"#,
            &format!(r#""slam": {{ "cast_time": "1", "cooldown": 100.0 {hold} }}, "haste_up":"#),
        )
    };
    let (_, casts) = run(&def(r#", "swing_hold": "push""#), rot, 7.0);
    assert_eq!(times(&casts, "slam"), [0.0]);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0]);
    let (_, casts) = run(&def(""), rot, 7.0);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0]);
}

/// The buff falling cancels the pending swing: up 1 → 4.5, swings at 1
/// and 3 (the one due at 5 never lands). A swing due at the very instant
/// the buff falls doesn't land either: up 1 → 5, still 1 and 3, where a
/// 5.5 s buff (to 6.5) adds the swing at 5.
#[test]
fn the_buff_falling_cancels_the_swing() {
    let gate = r#", "buff": "beast""#;
    let (_, casts) = run(&summoning("1", "100.0", "3.5", gate), SUMMON, 9.0);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0]);
    let (_, casts) = run(&summoning("1", "100.0", "4.0", gate), SUMMON, 9.0);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0]);
    let (_, casts) = run(&summoning("1", "100.0", "5.5", gate), SUMMON, 9.0);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0, 5.0]);
}

/// The same tie when the buff's expiry is queued AFTER the swing: the
/// beast's duration reads its own state (`5 - 4 × buff.beast`: 5 when
/// summoned, 1 on a refresh). Summons (1 s casts, 3 s cooldown) land at
/// 1 (up to 6) and 4, whose refresh moves the fall to 5 — queued after
/// the swing due at 5 (scheduled at 3). That swing still doesn't land:
/// 1 and 3. Contrast a refresh to 1.5 s (`5 - 3.5 × buff.beast`, the
/// fall at 5.5): 1, 3, 5.
#[test]
fn a_swing_queued_before_its_buff_s_fall_still_does_not_land() {
    let gate = r#", "buff": "beast""#;
    let (_, casts) = run(
        &summoning("1", "3.0", "\"5 - 4 * buff.beast\"", gate),
        SUMMON,
        6.9,
    );
    assert_eq!(times(&casts, "summon"), [0.0, 3.0, 6.0]);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0]);
    let (_, casts) = run(
        &summoning("1", "3.0", "\"5 - 3.5 * buff.beast\"", gate),
        SUMMON,
        6.9,
    );
    assert_eq!(times(&casts, "melee"), [1.0, 3.0, 5.0]);
}

/// A later summon starts a fresh clock: `summon` (a 1 s cast, cast
/// whenever the beast is down) puts `beast` up 1 → 3.5 and 4.5 → 7.
/// Swings at 1, 3, then 4.5 and 6.5 in a 7.9 s fight — where a clock
/// that kept running from 1 would land at 5 and 7.
#[test]
fn a_new_summon_starts_a_fresh_clock() {
    let gate = r#", "buff": "beast""#;
    let rot = r#"{ "rules": [ { "action": "summon", "when": "buff.beast == 0" } ] }"#;
    let (_, casts) = run(&summoning("1", "0.0", "2.5", gate), rot, 7.9);
    assert_eq!(times(&casts, "summon"), [0.0, 3.5, 7.0]);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0, 4.5, 6.5]);
}

/// A reapplication of the live buff doesn't restart the clock: summons
/// at 0 → 1 and 1 → 2 (a 1 s cast, no cooldown, 5 s buff refreshed to
/// 7): swings at 1, 3, 5 (not 2, 4, 6) and, the buff now up to 7, none
/// at 7 — 3 swings in a 6.5 s fight. Contrast a single summon: the same.
#[test]
fn a_reapplication_keeps_the_clock() {
    let gate = r#", "buff": "beast""#;
    let (r, casts) = run(&summoning("1", "0.0", "5.0", gate), SUMMON, 6.5);
    assert!(times(&casts, "summon").len() >= 2);
    assert_eq!(times(&casts, "melee"), [1.0, 3.0, 5.0]);
    assert_eq!(r.total.total_damage, 300.0);
}

/// The period rescales as for any swing: Frenzy (instant, when the beast
/// is up) at 1, right after the summon's swing set the next for 3,
/// brings it in to 2; then 3, 4, 5 (period 1) to the buff's fall at 6.
/// Contrast no Frenzy: 1, 3, 5.
#[test]
fn a_gated_swing_rescales() {
    let gate = r#", "buff": "beast""#;
    let rot = r#"{ "rules": [ { "action": "summon" },
                              { "action": "haste_up", "when": "buff.beast" } ] }"#;
    let (_, casts) = run(&summoning("1", "100.0", "5.0", gate), rot, 7.0);
    assert_eq!(times(&casts, "haste_up"), [1.0]);
    assert_eq!(times(&casts, "melee"), [1.0, 2.0, 3.0, 4.0, 5.0]);
}

/// Expected mode gates too: at crit 50 (×1.5) the swings at 1, 3, 5 are
/// 450.
#[test]
fn expected_mode_gates() {
    let gate = r#", "buff": "beast""#;
    let (r, casts) = run_mode(
        &summoning("1", "100.0", "5.0", gate),
        SUMMON,
        7.0,
        50.0,
        sim::Mode::Expected,
    )
    .unwrap();
    assert_eq!(times(&casts, "melee"), [1.0, 3.0, 5.0]);
    assert_eq!(r.total.total_damage, 450.0);
}

/// Fail closed, naming the swing: an unknown buff (with a did-you-mean),
/// and an `ev_uptime: expected` buff, which is never discretely up.
#[test]
fn bad_gates_fail_to_compile() {
    let err = |def: &str| try_compile(def, IDLE).err().unwrap();
    let e = err(&summoning("1", "100.0", "5.0", r#", "buff": "beats""#));
    assert!(
        e.contains("swing `pet`: unknown buff `beats`") && e.contains("did you mean `beast`"),
        "{e}"
    );
    let ev = summoning("1", "100.0", "5.0", r#", "buff": "beast""#).replace(
        r#""beast": { "duration": 5.0 }"#,
        r#""beast": { "duration": 5.0, "ev_uptime": "expected" }"#,
    );
    let e = err(&ev);
    assert!(
        e.contains("swing `pet`: buff `beast` is `ev_uptime: expected`"),
        "{e}"
    );
}
