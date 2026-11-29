//! In-cast actions and decision polling: `Rule::while_casting`,
//! `SimDefaults::poll`, and the `gcd_remaining` / `cast_remaining` /
//! `casting.<action>` / `prev_gcd.<action>` words. Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! contrast run that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg × (1 + marked)` with
//! `dmg = 100`, where the `marked` condition is driven by the `mark`
//! buff: a cast deals 100, or 200 when measured with the mark up.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "conditions": ["marked"],
             "pipeline": [ { "name": "hit", "expr": "dmg * (1 + marked)" } ],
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

/// The run's report, and every cast start as `(time, action)`.
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<(f64, String)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted { action, .. } = e.kind {
                starts.push((e.time, action.to_string()));
            }
        },
    )
    .unwrap();
    // The traced run and the plain one agree.
    let plain = sim::run(&plan, &sp, &build, &scenario, sim::Mode::Expected).unwrap();
    assert_eq!(plain.total.total_damage, report.total.total_damage);
    (report, starts)
}

fn times(starts: &[(f64, String)], action: &str) -> Vec<f64> {
    starts
        .iter()
        .filter(|(_, a)| a == action)
        .map(|(t, _)| *t)
        .collect()
}

fn with_poll(simdef: &str, poll: &str) -> String {
    simdef.replacen("{", &format!(r#"{{ "defaults": {{ {poll} }},"#), 1)
}

/// `jab` (instant, on a 1.5s GCD) and `zap` (instant, off the GCD, 100s
/// cooldown) when `0 < gcd_remaining < 0.6`. With `poll: 0.25`, 3s:
/// t0 jab arms the lock to 1.5; polls at 0.25, 0.5, 0.75 see
/// gcd_remaining 1.25, 1, 0.75; the poll at 1.0 sees 0.5 → zap at 1.0;
/// t1.5 jab. Contrast without polling: nothing decides inside the lock
/// (no event lands there), and at 1.5 gcd_remaining is 0 → no zap.
#[test]
fn a_poll_rechecks_a_time_condition_inside_the_gcd_lock() {
    let def = r#"{ "actions": {
            "jab": { "cast_time": "0", "damage": {} },
            "zap": { "cast_time": "0", "gcd": 0, "cooldown": 100, "damage": {} } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [
          { "action": "zap", "when": "and(gcd_remaining > 0, gcd_remaining < 0.6)" },
          { "action": "jab" } ] }"#;
    let (_, polled) = run(&with_poll(def, r#""gcd": 1.5, "poll": 0.25"#), rot, 3.0);
    assert_eq!(times(&polled, "zap"), [1.0]);
    assert_eq!(times(&polled, "jab"), [0.0, 1.5]);
    let (_, plain) = run(&with_poll(def, r#""gcd": 1.5"#), rot, 3.0);
    assert_eq!(times(&plain, "zap"), Vec::<f64>::new());
    assert_eq!(times(&plain, "jab"), [0.0, 1.5]);
}

const BOLT_ZAP: &str = r#"{ "actions": {
        "bolt": { "cast_time": "2", "damage": {} },
        "zap": { "cast_time": "0", "cooldown": 10, "damage": {},
                 "effects": [ { "apply_buff": "mark" } ] } },
      "buffs": { "mark": { "duration": 10.0, "conditions": { "marked": 1.0 } } },
      "damage_objective": "hit" }"#;

fn zap_rule(while_casting: bool) -> String {
    format!(
        r#"{{ "rules": [
          {{ "action": "zap", "while_casting": {while_casting},
             "when": "and(casting.bolt, cast_remaining < 0.5)" }},
          {{ "action": "bolt" }} ] }}"#
    )
}

/// `bolt` (2s cast) and `zap` (instant, 10s cooldown, marks for 10s),
/// zap `while_casting` when `casting.bolt` and `cast_remaining < 0.5`,
/// `poll: 0.25`, 4s: bolt 0→2; polls see cast_remaining 1.75 … 0.5, and
/// at 1.75 it is 0.25 → zap at 1.75, inside the cast; bolt 2→4 (lands on
/// the horizon). The outer cast is untouched: 2 bolts, both measured at
/// completion with the mark up (200 each); zap is measured before its
/// own effect (100). Contrasts: without `while_casting`, or without
/// `poll` (no event lands inside the cast), zap never fires (and outside
/// a cast `casting.bolt` is 0): 2 unmarked bolts, 200.
#[test]
fn a_while_casting_rule_begins_inside_a_cast() {
    let (r, starts) = run(
        &with_poll(BOLT_ZAP, r#""poll": 0.25"#),
        &zap_rule(true),
        4.0,
    );
    assert_eq!(times(&starts, "zap"), [1.75]);
    assert_eq!(times(&starts, "bolt"), [0.0, 2.0]);
    assert_eq!(r.actions["bolt"].casts, 2);
    assert_eq!(r.actions["bolt"].damage, 400.0);
    assert_eq!(r.actions["zap"].damage, 100.0);
    for (simdef, rule) in [
        (with_poll(BOLT_ZAP, r#""poll": 0.25"#), zap_rule(false)),
        (BOLT_ZAP.to_string(), zap_rule(true)),
    ] {
        let (r, starts) = run(&simdef, &rule, 4.0);
        assert_eq!(times(&starts, "zap"), Vec::<f64>::new());
        assert_eq!(r.total.total_damage, 200.0);
    }
}

/// The same run with bolt measured at `cast_start`: the first bolt keeps
/// the snapshot it took at t0, before the in-cast mark (100, not 200);
/// the second starts at 2 with the mark up (200). Total 100 + 200 + zap
/// 100 = 400, against 500 measured at completion.
#[test]
fn an_in_cast_action_leaves_the_outer_cast_start_snapshot_alone() {
    let start = BOLT_ZAP.replace(
        r#""bolt": { "cast_time": "2","#,
        r#""bolt": { "cast_time": "2", "measure": "cast_start","#,
    );
    let (r, _) = run(&with_poll(&start, r#""poll": 0.25"#), &zap_rule(true), 4.0);
    assert_eq!(r.actions["bolt"].damage, 300.0);
    assert_eq!(r.total.total_damage, 400.0);
    let (r, _) = run(
        &with_poll(BOLT_ZAP, r#""poll": 0.25"#),
        &zap_rule(true),
        4.0,
    );
    assert_eq!(r.total.total_damage, 500.0);
}

/// A segmented outer cast: `channel` lands two 1s segments. zap fires
/// `while_casting` when `casting.channel`, `cast_remaining < 0.3` and
/// `segments_done == 1`,
/// `poll: 0.25`: cast_remaining runs to the IN-FLIGHT segment's landing
/// (polls at 1.25, 1.5 see 0.75, 0.5; at 1.75 it is 0.25 → zap at
/// 1.75). The decision reads the outer cast's live `segments_done` (1),
/// but inside zap's own pipeline it reads 0: zap's damage stats are
/// `dmg = 100 × (1 + segments_done)` → 100, not 200. Contrast: with
/// `segments_done == 0` in the rule, zap fires in the first segment, at
/// 0.75.
#[test]
fn cast_remaining_runs_to_the_in_flight_segment() {
    let def = r#"{ "defaults": { "poll": 0.25 }, "actions": {
            "channel": { "segments": [ { "duration": 1, "damage": {} },
                                       { "duration": 1, "damage": {} } ] },
            "zap": { "cast_time": "0", "cooldown": 10,
                     "damage": { "stats": { "dmg": "100 * (1 + segments_done)" } } } },
          "damage_objective": "hit" }"#;
    let rule = |seg: u32| {
        format!(
            r#"{{ "rules": [
              {{ "action": "zap", "while_casting": true,
                 "when": "and(casting.channel, and(cast_remaining < 0.3, segments_done == {seg}))" }},
              {{ "action": "channel" }} ] }}"#
        )
    };
    let (r, starts) = run(def, &rule(1), 2.0);
    assert_eq!(times(&starts, "zap"), [1.75]);
    assert_eq!(r.actions["zap"].damage, 100.0);
    assert_eq!(r.actions["channel"].damage, 200.0);
    let (_, starts) = run(def, &rule(0), 2.0);
    assert_eq!(times(&starts, "zap"), [0.75]);
}

/// `a` and `b` (instant, 1s GCD), `z` (instant, off the GCD): rules
/// `b` when `prev_gcd.a`, then `a`, then `z` when `casts.a == 1`. 4s:
/// t0 a, then z (off the GCD) in the same instant; t1 b (the last
/// GCD-bound cast was a — z does not count); t2 a; t3 b → 2 a, 2 b.
/// Contrast: `b` when `prev_gcd.b` never fires → 4 a.
#[test]
fn prev_gcd_names_the_last_gcd_bound_cast() {
    let def = r#"{ "defaults": { "gcd": 1 }, "actions": {
            "a": { "cast_time": "0", "damage": {} },
            "b": { "cast_time": "0", "damage": {} },
            "z": { "cast_time": "0", "gcd": 0, "cooldown": 100, "damage": {} } },
          "damage_objective": "hit" }"#;
    let rot = |prev: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "b", "when": "prev_gcd.{prev}" }},
                           {{ "action": "a" }},
                           {{ "action": "z", "when": "casts.a == 1" }} ] }}"#
        )
    };
    let (r, starts) = run(def, &rot("a"), 4.0);
    assert_eq!(times(&starts, "a"), [0.0, 2.0]);
    assert_eq!(times(&starts, "b"), [1.0, 3.0]);
    assert_eq!(times(&starts, "z"), [0.0]);
    assert_eq!(r.actions["b"].casts, 2);
    let (r, _) = run(def, &rot("b"), 4.0);
    assert_eq!(r.actions["a"].casts, 4);
    assert_eq!(r.actions["b"].casts, 0);
}

/// Idle, every in-cast word reads 0: `zap` when all four are 0 fires at
/// t0 (before anything is cast or locked). Contrast: requiring any one
/// of them nonzero at t0 never fires there.
#[test]
fn idle_in_cast_words_read_zero() {
    let def = r#"{ "actions": {
            "bolt": { "cast_time": "1", "gcd": 1, "damage": {} },
            "zap": { "cast_time": "0", "cooldown": 100, "damage": {} } },
          "damage_objective": "hit" }"#;
    let rot = |when: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "zap", "when": "{when}" }}, {{ "action": "bolt" }} ] }}"#
        )
    };
    let (_, starts) = run(
        def,
        &rot("and(and(gcd_remaining == 0, cast_remaining == 0), and(casting.bolt == 0, prev_gcd.bolt == 0))"),
        2.0,
    );
    assert_eq!(times(&starts, "zap"), [0.0]);
    for w in [
        "gcd_remaining > 0",
        "cast_remaining > 0",
        "casting.bolt",
        "prev_gcd.bolt",
    ] {
        let (_, starts) = run(def, &rot(w), 2.0);
        assert!(!times(&starts, "zap").contains(&0.0), "{w}");
    }
}

#[test]
fn in_cast_config_fails_closed() {
    let actions = r#""bolt": { "cast_time": "1" },
        "inst": { "cast_time": "0" },
        "gcd_bound": { "cast_time": "0", "gcd": 1 },
        "chan": { "segments": [ { "duration": 0 } ] }"#;
    let def = |defaults: &str| {
        format!(r#"{{ {defaults} "actions": {{ {actions} }}, "damage_objective": "hit" }}"#)
    };
    let rule = |extra: &str| format!(r#"{{ "rules": [ {{ {extra} }} ] }}"#);
    for (d, r, needle) in [
        (
            "",
            r#""action": "bolt", "while_casting": true"#,
            "needs an instant action",
        ),
        (
            "",
            r#""action": "chan", "while_casting": true"#,
            "needs an instant action",
        ),
        (
            "",
            r#""action": "gcd_bound", "while_casting": true"#,
            "needs an action off the GCD",
        ),
        (
            r#""defaults": { "gcd": 1.5 },"#,
            r#""action": "inst", "while_casting": true"#,
            "needs an action off the GCD",
        ),
        (
            "",
            r#""action": "inst", "while_casting": true, "interrupt": false"#,
            "cannot also `interrupt`",
        ),
        (
            r#""defaults": { "poll": 0 },"#,
            r#""action": "inst""#,
            "`defaults.poll` must be",
        ),
        (
            r#""defaults": { "poll": -1 },"#,
            r#""action": "inst""#,
            "`defaults.poll` must be",
        ),
        (
            "",
            r#""action": "inst", "when": "casting.nope""#,
            "casting.nope",
        ),
        (
            "",
            r#""action": "inst", "when": "prev_gcd.nope""#,
            "prev_gcd.nope",
        ),
    ] {
        let e = try_compile(&def(d), &rule(r)).unwrap_err();
        assert!(e.contains(needle), "{d} {r}: {e}");
    }
    // A while_casting rule on an instant, off-GCD action compiles, and so
    // does one whose action overrides a GCD default to 0.
    try_compile(
        &def(""),
        &rule(r#""action": "inst", "while_casting": true"#),
    )
    .unwrap();
    let off = def(r#""defaults": { "gcd": 1.5 },"#).replace(
        r#""inst": { "cast_time": "0" }"#,
        r#""inst": { "cast_time": "0", "gcd": 0 }"#,
    );
    try_compile(&off, &rule(r#""action": "inst", "while_casting": true"#)).unwrap();
    // The two new words are reserved names.
    for word in ["gcd_remaining", "cast_remaining"] {
        let d = format!(
            r#"{{ "actions": {{ "{word}": {{ "cast_time": "0" }} }}, "damage_objective": "hit" }}"#
        );
        let e = try_compile(&d, &rule(&format!(r#""action": "{word}""#))).unwrap_err();
        assert!(e.contains("reserved"), "{word}: {e}");
    }
}
