//! `SimDefaults::channel_lag`: a pause after a channel (a segmented
//! cast) lands its last segment, before the rotation may start anything.
//! Every pin is hand-derived from the schedule in its comment, and each
//! comes with a contrast run that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg`, `dmg = 100`. `chan` is a
//! two-segment channel (0.5 s each, so 0 → 1.0); `next` is an instant
//! with a 100 s cooldown, so its one cast start is the instant the
//! rotation was free again.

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

fn try_compile(simdef: &str, rotation: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).map_err(|e| e.to_string())?;
    let rotation: Rotation = serde_json::from_str(rotation).map_err(|e| e.to_string())?;
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    Ok((plan, sp))
}

const EV: sim::Mode = sim::Mode::Expected;
const MC: sim::Mode = sim::Mode::MonteCarlo {
    iterations: 1,
    seed: 7,
};

/// Every cast start of `iteration` as `(time, action)`.
fn starts(simdef: &str, rotation: &str, mode: sim::Mode, iteration: u32) -> Vec<(f64, String)> {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    starts_of(&plan, &sp, mode, iteration)
}

/// [`starts`] for an already compiled plan.
fn starts_of(
    plan: &plan::Plan,
    sp: &sim::SimPlan,
    mode: sim::Mode,
    iteration: u32,
) -> Vec<(f64, String)> {
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10.0 } ] }"#).unwrap();
    let mut out = Vec::new();
    sim::run_with_events(
        plan,
        sp,
        &build,
        &scenario,
        mode,
        iteration,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted { action, .. } = e.kind {
                out.push((e.time, action.to_string()));
            }
        },
    )
    .unwrap();
    out
}

fn times(s: &[(f64, String)], action: &str) -> Vec<f64> {
    s.iter()
        .filter(|(_, a)| a == action)
        .map(|(t, _)| *t)
        .collect()
}

/// `defaults` is the defaults block's body; `extra` adds actions.
fn def(defaults: &str, extra: &str) -> String {
    format!(
        r#"{{ "defaults": {{ {defaults} }}, "actions": {{
            "chan": {{ "segments": [ {{ "duration": 0.5, "damage": {{}} }},
                                     {{ "duration": 0.5, "damage": {{}} }} ] }},
            "next": {{ "cast_time": "0", "cooldown": 100, "damage": {{}} }} {extra} }},
          "damage_objective": "hit" }}"#
    )
}

const ROT: &str = r#"{ "rules": [ { "action": "chan", "when": "casts.chan < 1" },
                                  { "action": "next" } ] }"#;

const LAG: &str = r#""channel_lag": { "mean": 0.25 }"#;

/// The channel runs 0 → 1.0; with a 0.25 s lag `next` starts at 1.25, in
/// both modes (`stddev` 0: Monte Carlo's draw is exactly `mean`).
/// Contrast, no block: at 1.0.
#[test]
fn nothing_starts_until_the_lag_after_a_channel() {
    for mode in [EV, MC] {
        let s = starts(&def(LAG, ""), ROT, mode, 0);
        assert_eq!(times(&s, "chan"), [0.0]);
        assert_eq!(times(&s, "next"), [1.25], "{mode:?}");
        let s = starts(&def("", ""), ROT, mode, 0);
        assert_eq!(times(&s, "next"), [1.0], "{mode:?}");
    }
}

/// The GCD runs on through the lag: with `gcd` 1.5 the channel's lock
/// ends at 1.5, after a 0.25 s lag (1.25) — `next` at 1.5 either way. A
/// 0.75 s lag outlasts it: 1.75.
#[test]
fn the_lag_and_the_gcd_overlap() {
    let gcd = r#""gcd": 1.5, "#;
    let s = starts(&def(&format!("{gcd}{LAG}"), ""), ROT, EV, 0);
    assert_eq!(times(&s, "next"), [1.5]);
    let s = starts(
        &def(&format!(r#"{gcd}"channel_lag": {{ "mean": 0.75 }}"#), ""),
        ROT,
        EV,
        0,
    );
    assert_eq!(times(&s, "next"), [1.75]);
}

/// A cancelled channel pauses nothing: `nuke` (`time >= 0.5`) cancels
/// `chan` (`interrupt`) at its first boundary, 0.5, and `next` follows
/// at once, at 0.5. Contrast, `chan` uncancelled: 1.25.
#[test]
fn a_cancelled_channel_has_no_lag() {
    let nuke = r#", "nuke": { "cast_time": "0", "cooldown": 100, "damage": {} }"#;
    let rot = |interrupt: bool| {
        format!(
            r#"{{ "rules": [ {{ "action": "nuke", "when": "time >= 0.5" }},
                            {{ "action": "chan", "when": "casts.chan < 1", "interrupt": {interrupt} }},
                            {{ "action": "next" }} ] }}"#
        )
    };
    let s = starts(&def(LAG, nuke), &rot(true), EV, 0);
    assert_eq!(times(&s, "nuke"), [0.5]);
    assert_eq!(times(&s, "next"), [0.5]);
    let s = starts(&def(LAG, nuke), &rot(false), EV, 0);
    assert_eq!(times(&s, "nuke"), [1.25]);
    assert_eq!(times(&s, "next"), [1.25]);
}

/// A plain cast is no channel: `slow` (1.0 s cast) then `next` at 1.0,
/// lag or not.
#[test]
fn an_unsegmented_cast_has_no_lag() {
    let slow = r#", "slow": { "cast_time": "1.0", "damage": {} }"#;
    let rot = r#"{ "rules": [ { "action": "slow", "when": "casts.slow < 1" },
                              { "action": "next" } ] }"#;
    let s = starts(&def(LAG, slow), rot, EV, 0);
    assert_eq!(times(&s, "slow"), [0.0]);
    assert_eq!(times(&s, "next"), [1.0]);
}

/// Monte Carlo draws `max(0, Normal(0.25, 0.06))` per channel: over 4000
/// iterations the lag's mean is 0.25 and its standard deviation 0.06,
/// each to within 0.005 (4 standard errors and more), and no draw is
/// negative. The same iteration draws the same lag.
#[test]
fn monte_carlo_samples_the_lag() {
    let d = def(r#""channel_lag": { "mean": 0.25, "stddev": 0.06 }"#, "");
    let mc = sim::Mode::MonteCarlo {
        iterations: 4000,
        seed: 11,
    };
    let (plan, sp) = try_compile(&d, ROT).unwrap();
    let lags: Vec<f64> = (0..4000)
        .map(|i| times(&starts_of(&plan, &sp, mc, i), "next")[0] - 1.0)
        .collect();
    let n = lags.len() as f64;
    let mean = lags.iter().sum::<f64>() / n;
    let sd = (lags.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    assert!((mean - 0.25).abs() < 0.005, "{mean}");
    assert!((sd - 0.06).abs() < 0.005, "{sd}");
    assert!(lags.iter().all(|&x| x >= 0.0));
    assert_eq!(
        times(&starts_of(&plan, &sp, mc, 17), "next"),
        times(&starts_of(&plan, &sp, mc, 17), "next")
    );
}

/// Bad numbers, an identically zero lag, and an unknown key fail closed,
/// naming the field.
#[test]
fn bad_channel_lags_fail_closed() {
    for (block, want) in [
        (
            r#"{ "mean": -0.1 }"#,
            "`defaults.channel_lag.mean` must be a finite number >= 0",
        ),
        (
            r#"{ "mean": 0.2, "stddev": -1 }"#,
            "`defaults.channel_lag.stddev` must be a finite number >= 0",
        ),
        (
            r#"{ "mean": 0 }"#,
            "`defaults.channel_lag` is identically zero",
        ),
        (r#"{ "mean": 0.2, "sd": 0.1 }"#, "`defaults.channel_lag`"),
    ] {
        let err = try_compile(&def(&format!(r#""channel_lag": {block}"#), ""), ROT)
            .err()
            .unwrap_or_else(|| panic!("{block} compiled"));
        assert!(err.contains(want), "{block}: {err}");
    }
}
