//! `SimDefaults::reaction` and the `react.<buff>` rule symbol: a buff's
//! stack count as a player perceives it, a sampled reaction time after
//! each gain. Every pin is hand-derived from the schedule in its
//! comment, and each comes with a contrast run that changes only the
//! setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg`, `dmg = 100`. In every
//! schedule `arm` (instant) applies `b` at t0 and `strike` (instant, a
//! 100s cooldown so it fires once) is the top rule, gated on the symbol
//! under test; `strike`'s cast start is the instant the rotation saw `b`.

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

fn parse(simdef: &str, rotation: &str) -> (plan::Plan, SimDef, Rotation) {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(simdef).unwrap();
    let rotation: Rotation = serde_json::from_str(rotation).unwrap();
    (plan, simdef, rotation)
}

fn try_compile(simdef: &str, rotation: &str) -> Result<(plan::Plan, sim::SimPlan), String> {
    let (plan, simdef, rotation) = parse(simdef, rotation);
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    Ok((plan, sp))
}

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
}

const EV: sim::Mode = sim::Mode::Expected;

/// The report and every cast start as `(time, action)` of `iteration`.
fn run_iter(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    mode: sim::Mode,
    iteration: u32,
) -> (sim::SimReport, Vec<(f64, String)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut starts = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        mode,
        iteration,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted { action, .. } = e.kind {
                starts.push((e.time, action.to_string()));
            }
        },
    )
    .unwrap();
    (report, starts)
}

fn run(simdef: &str, rotation: &str, seconds: f64, mode: sim::Mode) -> Vec<(f64, String)> {
    run_iter(simdef, rotation, seconds, mode, 0).1
}

fn times(starts: &[(f64, String)], action: &str) -> Vec<f64> {
    starts
        .iter()
        .filter(|(_, a)| a == action)
        .map(|(t, _)| *t)
        .collect()
}

/// `arm` (instant, 100s cooldown) applies `b` (5s, up to 3 stacks,
/// refresh all); `strike` (instant, 100s cooldown) deals 100. `extra`
/// adds actions; `defaults` is the `defaults` block's body.
fn def(defaults: &str, extra: &str) -> String {
    format!(
        r#"{{ "defaults": {{ {defaults} }}, "actions": {{
            "arm": {{ "cast_time": "0", "cooldown": 100, "effects": [ {{ "apply_buff": "b" }} ] }},
            "strike": {{ "cast_time": "0", "cooldown": 100, "damage": {{}} }} {extra} }},
          "buffs": {{ "b": {{ "duration": 5.0, "max_stacks": 3,
                              "on_reapply": "add_refresh_all" }} }},
          "damage_objective": "hit" }}"#
    )
}

fn rot(gate: &str, rest: &str) -> String {
    format!(
        r#"{{ "rules": [ {{ "action": "strike", "when": "{gate}" }},
                        {{ "action": "arm" }} {rest} ] }}"#
    )
}

const FIXED: &str = r#""reaction": { "mean": 0.5 }"#;

/// Deterministic delay 0.5 (`stddev`/`tail` default 0). t0: strike's
/// gate is false, arm applies `b`; nothing else is ever queued before
/// the expiry at 5, so only the reaction's own wake can start strike —
/// at exactly 0.5, in both modes. Contrast: `buff.b` and `stacks.b`
/// see the gain at once, strike at 0 (chained after arm).
#[test]
fn a_gain_is_seen_after_the_reaction_time_even_while_idle() {
    for mode in [
        EV,
        sim::Mode::MonteCarlo {
            iterations: 3,
            seed: 9,
        },
    ] {
        let s = run(&def(FIXED, ""), &rot("react.b >= 1", ""), 10.0, mode);
        assert_eq!(times(&s, "arm"), [0.0]);
        assert_eq!(times(&s, "strike"), [0.5]);
    }
    for gate in ["buff.b", "stacks.b >= 1"] {
        let s = run(&def(FIXED, ""), &rot(gate, ""), 10.0, EV);
        assert_eq!(times(&s, "strike"), [0.0], "{gate}");
    }
}

/// The wake fires mid-cast for a `while_casting` rule: arm at 0, then
/// `slow` (2s cast) 0→2; strike (`while_casting`) at 0.5, inside the
/// cast. Contrast without `while_casting`: strike waits for the cast to
/// end, at 2.
#[test]
fn the_wake_reaches_a_while_casting_rule_mid_cast() {
    let slow = r#", "slow": { "cast_time": "2", "damage": {} }"#;
    let rules = |wc: bool| {
        format!(
            r#"{{ "rules": [ {{ "action": "strike", "when": "react.b >= 1", "while_casting": {wc} }},
                            {{ "action": "arm" }},
                            {{ "action": "slow", "when": "casts.slow < 1" }} ] }}"#
        )
    };
    let s = run(&def(FIXED, slow), &rules(true), 10.0, EV);
    assert_eq!(times(&s, "slow"), [0.0]);
    assert_eq!(times(&s, "strike"), [0.5]);
    let s = run(&def(FIXED, slow), &rules(false), 10.0, EV);
    assert_eq!(times(&s, "strike"), [2.0]);
}

/// A gain is perceived at the count BEFORE it: arm at 0 (react at 0.5),
/// `slow` (0.6s cast, applies `b`) lands 0.6 → 2 stacks; the first
/// reaction is over, so the rotation sees 1 until 0.6 + 0.5 = 1.1.
/// strike (`react.b >= 2`, `while_casting`, inside the second slow
/// 0.6→1.2) at 1.1. Contrast `stacks.b >= 2`: at 0.6.
#[test]
fn an_added_stack_is_seen_after_its_own_reaction() {
    let slow = r#", "slow": { "cast_time": "0.6", "effects": [ { "apply_buff": "b" } ] }"#;
    let rules = |gate: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "strike", "when": "{gate}", "while_casting": true }},
                            {{ "action": "arm" }},
                            {{ "action": "slow", "when": "casts.slow < 2" }} ] }}"#
        )
    };
    let s = run(&def(FIXED, slow), &rules("react.b >= 2"), 10.0, EV);
    assert_eq!(times(&s, "slow"), [0.0, 0.6]);
    assert!((times(&s, "strike")[0] - 1.1).abs() < 1e-12, "{s:?}");
    let s = run(&def(FIXED, slow), &rules("stacks.b >= 2"), 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.6]);
}

/// A gain while a reaction is pending RESTARTS it, keeping the count
/// seen before the first: arm at 0 (react at 0.5); `slow` (0.4s cast,
/// applies `b`) lands at 0.4 (pending → react at 0.9) and 0.8 (pending
/// → react at 1.3). strike (`react.b >= 1`, `while_casting`) at 1.3.
/// Contrast, slow casts 0.6s: its first landing at 0.6 is after the
/// reaction, so strike (mid-cast) at 0.5.
#[test]
fn a_gain_while_pending_restarts_the_reaction() {
    let slow = |t: &str| {
        format!(r#", "slow": {{ "cast_time": "{t}", "effects": [ {{ "apply_buff": "b" }} ] }}"#)
    };
    let rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 1", "while_casting": true },
                                { "action": "arm" },
                                { "action": "slow", "when": "casts.slow < 2" } ] }"#;
    let s = run(&def(FIXED, &slow("0.4")), rules, 10.0, EV);
    assert_eq!(times(&s, "slow"), [0.0, 0.4]);
    assert!((times(&s, "strike")[0] - 1.3).abs() < 1e-12, "{s:?}");
    let s = run(&def(FIXED, &slow("0.6")), rules, 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.5]);
}

/// A restart's superseded wake decides nothing: arm at 0 (react 0.5);
/// `slow` (0.3s) adds a stack at 0.3 → react 0.8. `late` (lowest rule,
/// `time >= 0.45`) first sees a decision at 0.8 (strike, then late) —
/// had the stale 0.5 wake decided, late would start at 0.5. Contrast,
/// `buff.b` gates strike (no reaction, no wake): the next decision
/// after 0.3 is `b`'s superseded 5.0 expiry (0.3's stack refreshed it
/// to 5.3), which — unlike a superseded reaction wake — still decides.
#[test]
fn a_superseded_wake_decides_nothing() {
    let extra = r#",
        "slow": { "cast_time": "0.3", "effects": [ { "apply_buff": "b" } ] },
        "late": { "cast_time": "0", "cooldown": 100 }"#;
    let rest = r#", { "action": "slow", "when": "casts.slow < 1" },
                    { "action": "late", "when": "time >= 0.45" }"#;
    let s = run(&def(FIXED, extra), &rot("react.b >= 1", rest), 10.0, EV);
    assert_eq!(times(&s, "slow"), [0.0]);
    assert!((times(&s, "strike")[0] - 0.8).abs() < 1e-12, "{s:?}");
    assert_eq!(times(&s, "late"), times(&s, "strike"));
    let s = run(&def(FIXED, extra), &rot("buff.b", rest), 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.0]);
    assert_eq!(times(&s, "late"), [5.0]);
}

/// A refresh that leaves the count alone does not restart: `b` capped
/// at 1 stack (`refresh`). arm at 0 (react at 0.5); `slow` (0.3s cast,
/// applies `b`) refreshes it at 0.3 → strike still at 0.5. Contrast,
/// `max_stacks` 2 (`add_refresh_all`): the landing at 0.3 adds a stack
/// while pending → react at 0.8.
#[test]
fn a_refresh_without_a_stack_change_does_not_restart() {
    let slow = r#", "slow": { "cast_time": "0.3", "effects": [ { "apply_buff": "b" } ] }"#;
    let rules = rot(
        "react.b >= 1",
        r#", { "action": "slow", "when": "casts.slow < 1" }"#,
    );
    let capped = def(FIXED, slow).replace(
        r#""max_stacks": 3,
                              "on_reapply": "add_refresh_all""#,
        r#""max_stacks": 1, "on_reapply": "refresh""#,
    );
    assert!(capped.contains(r#""on_reapply": "refresh""#));
    let s = run(&capped, &rules, 10.0, EV);
    assert_eq!(times(&s, "slow"), [0.0]);
    assert_eq!(times(&s, "strike"), [0.5]);
    let s = run(&def(FIXED, slow), &rules, 10.0, EV);
    assert!((times(&s, "strike")[0] - 0.8).abs() < 1e-12, "{s:?}");
}

/// Losing the buff is seen at once, and a reaction pending at the loss
/// reveals nothing: arm at 0 (react at 0.5), `pop` (instant,
/// `remove_buff`) at 0 right after it. strike never fires. Contrast
/// without pop: strike at 0.5.
#[test]
fn a_removal_is_seen_at_once_even_with_a_reaction_pending() {
    let pop =
        r#", "pop": { "cast_time": "0", "cooldown": 100, "effects": [ { "remove_buff": "b" } ] }"#;
    let s = run(
        &def(FIXED, pop),
        &rot("react.b >= 1", r#", { "action": "pop", "when": "buff.b" }"#),
        10.0,
        EV,
    );
    assert_eq!(times(&s, "pop"), [0.0]);
    assert_eq!(times(&s, "strike"), Vec::<f64>::new());
    let s = run(&def(FIXED, pop), &rot("react.b >= 1", ""), 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.5]);
}

/// A loss also lowers the count a pending reaction will fall back to:
/// arm at 0 (react 0.5); `slow` (0.6s) lands at 0.6 → 2 stacks, seen 1
/// until 1.1; `pop` (`stacks.b >= 2`) removes both at 0.6; `rearm`
/// (0.2s) lands at 0.8 → 1 stack while pending: the seen count falls
/// to the 0 the loss left, react at 1.3. strike (gated on
/// `casts.pop >= 1` too) at 1.3, not 0.8.
#[test]
fn a_loss_while_pending_lowers_the_seen_count() {
    let extra = r#",
        "slow": { "cast_time": "0.6", "effects": [ { "apply_buff": "b" } ] },
        "pop": { "cast_time": "0", "cooldown": 100, "effects": [ { "remove_buff": "b" } ] },
        "rearm": { "cast_time": "0.2", "effects": [ { "apply_buff": "b" } ] }"#;
    let rules = rot(
        "and(react.b >= 1, casts.pop >= 1)",
        r#", { "action": "pop", "when": "stacks.b >= 2" },
             { "action": "slow", "when": "casts.slow < 1" },
             { "action": "rearm", "when": "and(casts.pop >= 1, casts.rearm < 1)" }"#,
    );
    let s = run(&def(FIXED, extra), &rules, 10.0, EV);
    assert_eq!(times(&s, "slow"), [0.0]);
    assert_eq!(times(&s, "pop"), [0.6]);
    assert_eq!(times(&s, "rearm"), [0.6]);
    assert!((times(&s, "strike")[0] - 1.3).abs() < 1e-12, "{s:?}");
}

/// EV takes the delay as exactly `mean + tail`: 0.375 + 0.125 = 0.5
/// (both exact in binary), whatever `stddev` says. Contrast `tail: 0`:
/// 0.375.
#[test]
fn expected_value_uses_mean_plus_tail() {
    let d = def(
        r#""reaction": { "mean": 0.375, "stddev": 0.1, "tail": 0.125 }"#,
        "",
    );
    let s = run(&d, &rot("react.b >= 1", ""), 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.5]);
    let d = def(r#""reaction": { "mean": 0.375, "stddev": 0.1 }"#, "");
    let s = run(&d, &rot("react.b >= 1", ""), 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.375]);
}

/// Monte Carlo samples `max(0, Normal(mean, stddev)) + Exponential(tail)`
/// per gain. `strike` applies `seen` (100s), so its uptime over a 10s
/// fight is `(10 − delay) / 10` and the pooled uptime gives the mean
/// delay as `10 × (1 − uptime)`.
///
/// - `mean 0.42, stddev 0.06, tail 0.1`: the mean delay is `0.52`
///   (truncation at 0 is 7 sd away), sd `√(0.06² + 0.1²) ≈ 0.117`, so
///   the mean of 4000 draws is within `0.01` (≈ 5 standard errors).
/// - `mean 0, stddev 0.3, tail 0.2`: half the normal draws clamp to 0,
///   so the mean is `0.3 / √(2π) + 0.2 ≈ 0.3197` — clamping the SUM
///   instead (`max(0, N + E)`) would give about `0.24`.
///
/// And no traced iteration's delay is negative (strike never precedes
/// arm) nor below the clamp.
#[test]
fn monte_carlo_samples_the_ex_gaussian() {
    let seen = r#", "strike": { "cast_time": "0", "cooldown": 100,
                               "effects": [ { "apply_buff": "seen" } ] }"#;
    let d = |reaction: &str| {
        def(&format!(r#""reaction": {reaction}"#), "")
            .replace(
                r#""strike": { "cast_time": "0", "cooldown": 100, "damage": {} } "#,
                &seen[2..],
            )
            .replace(
                r#""on_reapply": "add_refresh_all" }"#,
                r#""on_reapply": "add_refresh_all" },
                   "seen": { "duration": 100.0 }"#,
            )
    };
    let rules = rot("react.b >= 1", "");
    for (reaction, want) in [
        (r#"{ "mean": 0.42, "stddev": 0.06, "tail": 0.1 }"#, 0.52),
        (
            r#"{ "mean": 0, "stddev": 0.3, "tail": 0.2 }"#,
            0.3 / (2.0 * std::f64::consts::PI).sqrt() + 0.2,
        ),
    ] {
        let mc = sim::Mode::MonteCarlo {
            iterations: 4000,
            seed: 11,
        };
        let (plan, sp) = try_compile(&d(reaction), &rules).unwrap();
        let r = sim::run(&plan, &sp, &build(), &scenario(10.0), mc).unwrap();
        let mean_delay = 10.0 * (1.0 - r.buffs["seen"].uptime);
        assert!(
            (mean_delay - want).abs() < 0.01,
            "{reaction}: mean delay {mean_delay}, want {want}"
        );
        let few = sim::Mode::MonteCarlo {
            iterations: 40,
            seed: 11,
        };
        let mut distinct = std::collections::BTreeSet::new();
        for i in 0..40 {
            let (_, s) = run_iter(&d(reaction), &rules, 10.0, few, i);
            let t = times(&s, "strike");
            assert_eq!(t.len(), 1, "{reaction} #{i}: {s:?}");
            assert!(t[0] >= 0.0, "{reaction} #{i}: {t:?}");
            distinct.insert(t[0].to_bits());
        }
        assert!(distinct.len() > 20, "{reaction}: draws should vary");
    }
}

/// A `reaction` block no rule reads draws nothing: the same Monte Carlo
/// report, bit for bit, as without it. (A SimDef without the block at
/// all is proven unchanged by the untouched suite and the byte-identical
/// `diablo4_rotation` example.)
#[test]
fn an_unread_reaction_changes_nothing() {
    let d = def("", "").replace(
        r#""damage": {} }"#,
        r#""damage": {} },
        "proc_src": { "cast_time": "1", "damage": {} }"#,
    );
    let rules = rot("buff.b", r#", { "action": "proc_src" }"#);
    let mc = sim::Mode::MonteCarlo {
        iterations: 50,
        seed: 3,
    };
    let (plan, sp) = try_compile(&d, &rules).unwrap();
    let plain = sim::run(&plan, &sp, &build(), &scenario(10.0), mc).unwrap();
    let with = d.replacen(
        r#""defaults": {  }"#,
        r#""defaults": { "reaction": { "mean": 0.5, "tail": 0.2 } }"#,
        1,
    );
    assert!(with.contains("reaction"));
    let (plan, sp) = try_compile(&with, &rules).unwrap();
    let r = sim::run(&plan, &sp, &build(), &scenario(10.0), mc).unwrap();
    assert_eq!(format!("{plain:?}"), format!("{r:?}"));
}

#[test]
fn react_without_a_reaction_block_fails_closed() {
    let err = try_compile(&def("", ""), &rot("react.b >= 1", "")).expect_err("must fail");
    assert!(err.contains("react.b"), "{err}");
    assert!(err.contains("defaults.reaction"), "{err}");
}

#[test]
fn react_of_an_unknown_buff_fails_like_stacks() {
    let err = try_compile(&def(FIXED, ""), &rot("react.nope >= 1", "")).expect_err("must fail");
    assert!(err.contains("react.nope"), "{err}");
    let stacks = try_compile(&def(FIXED, ""), &rot("stacks.nope >= 1", "")).expect_err("must fail");
    assert_eq!(err, stacks.replace("stacks.nope", "react.nope"));
}

#[test]
fn react_outside_a_rule_condition_fails_closed() {
    let d = def(FIXED, "").replace(r#""duration": 5.0"#, r#""duration": "5 + react.b""#);
    let err = try_compile(&d, &rot("buff.b", "")).expect_err("must fail");
    assert!(err.contains("react.b"), "{err}");
    assert!(err.contains("rule"), "{err}");
}

#[test]
fn bad_reaction_numbers_fail_closed() {
    for bad in [
        r#"{ "mean": -0.1 }"#,
        r#"{ "mean": 0.5, "stddev": -1 }"#,
        r#"{ "mean": 0.5, "tail": -0.2 }"#,
        r#"{ "mean": 0, "stddev": 0, "tail": 0 }"#,
    ] {
        let d = def(&format!(r#""reaction": {bad}"#), "");
        let err = try_compile(&d, &rot("react.b >= 1", "")).expect_err(bad);
        assert!(err.contains("defaults.reaction"), "{bad}: {err}");
    }
    // NaN cannot be written in JSON; a Rust-built SimDef can carry one.
    for field in ["mean", "stddev", "tail"] {
        let (plan, mut simdef, rotation) = parse(&def(FIXED, ""), &rot("react.b >= 1", ""));
        let r = simdef.defaults.reaction.as_mut().unwrap();
        match field {
            "mean" => r.mean = f64::NAN,
            "stddev" => r.stddev = f64::INFINITY,
            _ => r.tail = f64::NAN,
        }
        let err = sim::compile(&plan, &simdef, &rotation)
            .expect_err(field)
            .to_string();
        assert!(err.contains(&format!("defaults.reaction.{field}")), "{err}");
    }
}

#[test]
fn an_unknown_reaction_key_fails_closed() {
    let d = def(r#""reaction": { "mean": 0.5, "sttdev": 0.1 }"#, "");
    let err = try_compile(&d, &rot("react.b >= 1", "")).expect_err("must fail");
    assert!(err.contains("sttdev"), "{err}");
    assert!(err.contains("stddev"), "did-you-mean: {err}");
    // `_` annotations pass, like everywhere else.
    let d = def(r#""reaction": { "mean": 0.5, "_source": "SimC logs" }"#, "");
    assert!(try_compile(&d, &rot("react.b >= 1", "")).is_ok());
}

/// An `ev_uptime: expected` buff is a probability in EV, not a count:
/// its `react.` word is forbidden like its `stacks.` word.
#[test]
fn react_of_an_expected_uptime_buff_fails_closed() {
    let d = def(FIXED, "").replace(
        r#""max_stacks": 3,
                              "on_reapply": "add_refresh_all" }"#,
        r#""ev_uptime": "expected" }"#,
    );
    assert!(d.contains("ev_uptime"));
    let err = try_compile(&d, &rot("react.b >= 1", "")).expect_err("must fail");
    assert!(
        err.contains("react.b") && err.contains("ev_uptime"),
        "{err}"
    );
}

/// `interrupt_if` is a rule condition too: arm at 0 (react 0.5), then
/// `channel` (two 1s segments) 0→2. At the 1.0 boundary
/// `interrupt_if: "react.b >= 1"` holds and strike (above it) is
/// eligible → cancel, strike at 1.0. Contrast `react.b >= 2`: no
/// cancel, strike when the channel ends at 2.
#[test]
fn interrupt_if_reads_react_too() {
    let channel = r#", "channel": { "segments": [ { "duration": 1, "damage": {} },
                                                 { "duration": 1, "damage": {} } ] }"#;
    let rules = |n: u32| {
        rot(
            "react.b >= 1",
            &format!(
                r#", {{ "action": "channel", "when": "casts.channel < 1",
                        "interrupt_if": "react.b >= {n}" }}"#
            ),
        )
    };
    let s = run(&def(FIXED, channel), &rules(1), 10.0, EV);
    assert_eq!(times(&s, "channel"), [0.0]);
    assert_eq!(times(&s, "strike"), [1.0]);
    let s = run(&def(FIXED, channel), &rules(2), 10.0, EV);
    assert_eq!(times(&s, "strike"), [2.0]);
}

// ---------------------------------------------------------------------
// `ProcDef::seen`: a proc's gains perceived at once when it holds.
//
// `zap` (instant, 100s cooldown unless overridden) fires proc `p`
// (`on_cast` of zap only, chance 1), which applies `b`; `seen` is the
// proc's `seen` key (omitted when `None`). `arm` applies `b` from an
// ACTION's own effects.
// ---------------------------------------------------------------------

/// `zap`'s body, proc `p`'s trigger and `seen`; `defaults` and `extra`
/// as in [`def`].
fn seen_def(defaults: &str, zap: &str, trigger: &str, seen: Option<&str>, extra: &str) -> String {
    let seen = seen.map_or(String::new(), |e| format!(r#", "seen": "{e}""#));
    format!(
        r#"{{ "defaults": {{ {defaults} }}, "actions": {{
            "arm": {{ "cast_time": "0", "cooldown": 100, "effects": [ {{ "apply_buff": "b" }} ] }},
            "strike": {{ "cast_time": "0", "cooldown": 100, "damage": {{}} }},
            "zap": {{ {zap} }} {extra} }},
          "buffs": {{ "b": {{ "duration": 5.0, "max_stacks": 3,
                              "on_reapply": "add_refresh_all" }} }},
          "procs": {{ "p": {{ "trigger": "{trigger}", "chance": "1", "actions": ["zap"],
                             "effects": [ {{ "apply_buff": "b" }} ] {seen} }} }},
          "damage_objective": "hit" }}"#
    )
}

const ZAP: &str = r#""cast_time": "0", "cooldown": 100"#;

fn zap_rot(gate: &str, rest: &str) -> String {
    format!(
        r#"{{ "rules": [ {{ "action": "strike", "when": "{gate}" }},
                        {{ "action": "zap", "when": "casts.zap < 2" }} {rest} ] }}"#
    )
}

const MC3: sim::Mode = sim::Mode::MonteCarlo {
    iterations: 3,
    seed: 9,
};

/// zap at 0 fires `p`, which applies `b`. `seen: "1"`: the rotation
/// sees it at once, strike at 0, in both modes. `seen: "0"` and no
/// `seen`: the 0.5 reaction, strike at 0.5.
#[test]
fn a_seen_proc_gain_is_perceived_at_once() {
    for mode in [EV, MC3] {
        for (seen, want) in [(Some("1"), 0.0), (Some("0"), 0.5), (None, 0.5)] {
            let d = seen_def(FIXED, ZAP, "on_cast", seen, "");
            let s = run(&d, &zap_rot("react.b >= 1", ""), 10.0, mode);
            assert_eq!(times(&s, "zap"), [0.0], "{seen:?} {mode:?}");
            assert_eq!(times(&s, "strike"), [want], "{seen:?} {mode:?}");
        }
    }
}

/// `seen` reads the firing's live state: zap (1s cooldown) at 0 and 1,
/// `seen: "casts.zap >= 2"` (the landing counts its own cast). The
/// first stack is seen at 0.5, the second at once at 1: strike
/// (`react.b >= 2`) at 1. Contrast `seen: "0"`: 1.5.
#[test]
fn seen_is_evaluated_per_firing() {
    let zap = r#""cast_time": "0", "cooldown": 1"#;
    let rules = zap_rot("react.b >= 2", "");
    for mode in [EV, MC3] {
        let d = seen_def(FIXED, zap, "on_cast", Some("casts.zap >= 2"), "");
        let s = run(&d, &rules, 10.0, mode);
        assert_eq!(times(&s, "zap"), [0.0, 1.0], "{mode:?}");
        assert_eq!(times(&s, "strike"), [1.0], "{mode:?}");
        let d = seen_def(FIXED, zap, "on_cast", Some("0"), "");
        let s = run(&d, &rules, 10.0, mode);
        assert_eq!(times(&s, "strike"), [1.5], "{mode:?}");
    }
}

/// An ACTION's own `apply_buff` is out of scope: arm at 0 still waits
/// 0.5 though `p` has `seen: "1"`.
#[test]
fn an_action_effect_gain_still_waits() {
    let d = seen_def(FIXED, ZAP, "on_cast", Some("1"), "");
    let rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 1" },
                                { "action": "arm" } ] }"#;
    for mode in [EV, MC3] {
        let s = run(&d, rules, 10.0, mode);
        assert_eq!(times(&s, "arm"), [0.0]);
        assert_eq!(times(&s, "strike"), [0.5], "{mode:?}");
    }
}

/// A seen gain ENDS a pending reaction: arm at 0 (react 0.5), then zap
/// (0.2s cast) lands at 0.2 with `seen: "1"` — the player now sees the
/// live count, strike at 0.2. Contrast `seen: "0"`: the landing
/// restarts the reaction, strike at 0.7.
#[test]
fn a_seen_gain_ends_a_pending_reaction() {
    let slow_zap = r#""cast_time": "0.2", "cooldown": 100"#;
    let rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 1" },
                                { "action": "arm" },
                                { "action": "zap", "when": "casts.zap < 1" } ] }"#;
    for mode in [EV, MC3] {
        let d = seen_def(FIXED, slow_zap, "on_cast", Some("1"), "");
        let s = run(&d, rules, 10.0, mode);
        assert_eq!(times(&s, "arm"), [0.0]);
        assert_eq!(times(&s, "zap"), [0.0]);
        assert_eq!(times(&s, "strike"), [0.2], "{mode:?}");
        let d = seen_def(FIXED, slow_zap, "on_cast", Some("0"), "");
        let s = run(&d, rules, 10.0, mode);
        assert!(
            (times(&s, "strike")[0] - 0.7).abs() < 1e-12,
            "{mode:?} {s:?}"
        );
    }
}

/// A travelling cast's `on_hit` proc evaluates `seen` at the IMPACT:
/// zap (travel 0.3) at 0, `seen: "time >= 0.3"` holds at the impact
/// (it would not at the landing, t=0), so `b` at 0.3 is seen at once:
/// strike at 0.3. Contrast `seen: "time < 0.3"` (true at the landing
/// only): 0.8. (Monte Carlo only: EV refuses travel.)
#[test]
fn a_travelling_cast_evaluates_seen_at_the_impact() {
    let flying = r#""cast_time": "0", "cooldown": 100, "travel": 0.3, "damage": {}"#;
    let rules = zap_rot("react.b >= 1", "");
    let d = seen_def(FIXED, flying, "on_hit", Some("time >= 0.3"), "");
    let s = run(&d, &rules, 10.0, MC3);
    assert_eq!(times(&s, "strike"), [0.3]);
    let d = seen_def(FIXED, flying, "on_hit", Some("time < 0.3"), "");
    let s = run(&d, &rules, 10.0, MC3);
    assert!((times(&s, "strike")[0] - 0.8).abs() < 1e-12, "{s:?}");
}

/// A seen gain draws NOTHING from the buff's reaction stream. Run A:
/// zap at 0 gives `b` seen at once, then `slow` (1s cast, applies `b`
/// from its own effects) lands at 1 — its delay is the stream's FIRST
/// draw, so strike (`react.b >= 2`) at `1 + d₁`. Run B: no zap; slow
/// lands at 1 and strike (`react.b >= 1`) at `1 + d₁` too, iteration by
/// iteration. Contrast `seen: "0"` in A: zap's gain takes `d₁`, slow's
/// `d₂`, and the runs disagree.
#[test]
fn a_seen_gain_draws_nothing_from_the_reaction_stream() {
    let slow = r#", "slow": { "cast_time": "1", "effects": [ { "apply_buff": "b" } ] }"#;
    let a_rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 2" },
                                  { "action": "zap", "when": "casts.zap < 1" },
                                  { "action": "slow", "when": "casts.slow < 1" } ] }"#;
    let b_rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 1" },
                                  { "action": "slow", "when": "casts.slow < 1" } ] }"#;
    let mc = sim::Mode::MonteCarlo {
        iterations: 20,
        seed: 13,
    };
    let reaction = r#""reaction": { "mean": 0.5, "stddev": 0.1 }"#;
    let mut differ = 0;
    for i in 0..20 {
        let strike = |seen: &str, rules: &str| {
            let d = seen_def(reaction, ZAP, "on_cast", Some(seen), slow);
            times(&run_iter(&d, rules, 10.0, mc, i).1, "strike")
        };
        let a = strike("1", a_rules);
        let b = strike("1", b_rules);
        assert_eq!(a.len(), 1, "#{i}: {a:?}");
        assert!(a[0] > 1.0, "#{i}: {a:?}");
        assert_eq!(a, b, "#{i}");
        differ += usize::from(strike("0", a_rules) != b);
    }
    assert!(differ > 10, "the contrast must move the draws: {differ}/20");
}

#[test]
fn seen_without_a_reaction_block_fails_closed() {
    let d = seen_def("", ZAP, "on_cast", Some("1"), "");
    let err = try_compile(&d, &zap_rot("buff.b", "")).expect_err("must fail");
    assert!(err.contains("proc `p`"), "{err}");
    assert!(err.contains("seen"), "{err}");
    assert!(err.contains("defaults.reaction"), "{err}");
    // Absent `seen` without the block is fine.
    let d = seen_def("", ZAP, "on_cast", None, "");
    assert!(try_compile(&d, &zap_rot("buff.b", "")).is_ok());
}

#[test]
fn seen_is_checked_like_chance() {
    // `react.<buff>` is a rule-condition word only.
    let d = seen_def(FIXED, ZAP, "on_cast", Some("react.b >= 1"), "");
    let err = try_compile(&d, &zap_rot("react.b >= 1", "")).expect_err("must fail");
    assert!(
        err.contains("proc `p` seen") && err.contains("react.b"),
        "{err}"
    );
    // An unknown name is the usual positioned error.
    let d = seen_def(FIXED, ZAP, "on_cast", Some("nope"), "");
    let err = try_compile(&d, &zap_rot("react.b >= 1", "")).expect_err("must fail");
    assert!(
        err.contains("proc `p` seen") && err.contains("nope"),
        "{err}"
    );
}

/// `seen` sees an EARLIER fire of the same batch: zap hits twice
/// (`hits_per_use` 2) and `p` rolls `per_hit` (no ICD), so it fires
/// twice at 0. `seen: "stacks.b >= 1"` is false at the first fire (the
/// 0.5 reaction starts) and true at the second, which ends it: strike
/// (`react.b >= 2`) at 0. Had `seen` read the state from before the
/// batch, both fires would wait: 0.5.
#[test]
fn seen_reads_an_earlier_fire_in_the_same_batch() {
    let twice = r#""cast_time": "0", "cooldown": 100,
                   "damage": { "stats": { "hits_per_use": "2" } }"#;
    let d = seen_def(FIXED, twice, "on_hit", Some("stacks.b >= 1"), "")
        .replace(r#""chance": "1","#, r#""chance": "1", "rolls": "per_hit","#);
    assert!(d.contains("per_hit"));
    for mode in [EV, MC3] {
        let s = run(&d, &zap_rot("react.b >= 2", ""), 10.0, mode);
        assert_eq!(times(&s, "strike"), [0.0], "{mode:?}");
        let d = d.replace("stacks.b >= 1", "stacks.b >= 9");
        let s = run(&d, &zap_rot("react.b >= 2", ""), 10.0, mode);
        assert_eq!(times(&s, "strike"), [0.5], "{mode:?}");
    }
}

// ---- `gains: "each"`: every gained stack on its own delay ----

const EACH: &str = r#""reaction": { "mean": 0.5, "gains": "each" }"#;

/// The restart schedule under `each`: arm at 0 (seen at 0.5); `slow`
/// (0.4s) adds stacks at 0.4 (seen at 0.9) and 0.8 (seen at 1.3). The
/// first gain is seen at its own 0.5 whatever arrived since: strike
/// (`react.b >= 1`, `while_casting`) at 0.5. `react.b >= 2` at 0.9,
/// `>= 3` at 1.3. Contrast `restart` (the default): all three at 1.3.
#[test]
fn each_gain_is_seen_after_its_own_reaction() {
    let slow = r#", "slow": { "cast_time": "0.4", "effects": [ { "apply_buff": "b" } ] }"#;
    let rules = |gate: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "strike", "when": "{gate}", "while_casting": true }},
                            {{ "action": "arm" }},
                            {{ "action": "slow", "when": "casts.slow < 2" }} ] }}"#
        )
    };
    for mode in [EV, MC3] {
        for (gate, each, restart) in [
            ("react.b >= 1", 0.5, 1.3),
            ("react.b >= 2", 0.9, 1.3),
            ("react.b >= 3", 1.3, 1.3),
        ] {
            let s = run(&def(EACH, slow), &rules(gate), 10.0, mode);
            assert_eq!(times(&s, "slow"), [0.0, 0.4]);
            assert!(
                (times(&s, "strike")[0] - each).abs() < 1e-12,
                "{gate} {mode:?} {s:?}"
            );
            let s = run(&def(FIXED, slow), &rules(gate), 10.0, mode);
            assert!(
                (times(&s, "strike")[0] - restart).abs() < 1e-12,
                "{gate} {mode:?} {s:?}"
            );
        }
    }
}

/// A gain of several stacks at once draws one delay per stack, each in
/// stack order from the buff's stream: `arm3` applies `b` three times at
/// 0; under EV all three are seen at 0.5. Monte Carlo with `stddev`
/// draws three different delays: `react.b >= 1` fires no later than
/// `>= 3` in the same iteration, and strictly earlier in some.
#[test]
fn a_multi_stack_gain_draws_a_delay_per_stack() {
    let arm3 = r#", "arm3": { "cast_time": "0", "cooldown": 100,
        "effects": [ { "apply_buff": "b" }, { "apply_buff": "b" }, { "apply_buff": "b" } ] }"#;
    let rules = |gate: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "strike", "when": "{gate}" }},
                            {{ "action": "arm3" }} ] }}"#
        )
    };
    let s = run(&def(EACH, arm3), &rules("react.b >= 3"), 10.0, EV);
    assert_eq!(times(&s, "strike"), [0.5]);
    let sd = r#""reaction": { "mean": 0.5, "stddev": 0.1, "gains": "each" }"#;
    let mc = sim::Mode::MonteCarlo {
        iterations: 20,
        seed: 3,
    };
    let mut earlier = 0;
    for i in 0..20 {
        let first = times(
            &run_iter(&def(sd, arm3), &rules("react.b >= 1"), 10.0, mc, i).1,
            "strike",
        )[0];
        let all = times(
            &run_iter(&def(sd, arm3), &rules("react.b >= 3"), 10.0, mc, i).1,
            "strike",
        )[0];
        assert!(first <= all, "{i}: {first} > {all}");
        earlier += usize::from(first < all);
    }
    assert!(earlier > 0);
}

/// A loss under `each` caps the perceived count at once, and the next
/// gain drops the pending stacks the loss took: the restart test's
/// schedule (arm 0 → seen 0.5; slow lands 0.6, pending to 1.1; pop
/// removes both at 0.6; rearm lands 0.8, pending to 1.3). The 1.1 stack
/// is gone, so strike waits for rearm's own: 1.3 — the same as
/// `restart`. Contrast without pop: slow's stack at 1.1 (strike gated on
/// `react.b >= 2`).
#[test]
fn each_a_loss_drops_the_lost_pending_stacks() {
    let extra = r#",
        "slow": { "cast_time": "0.6", "effects": [ { "apply_buff": "b" } ] },
        "pop": { "cast_time": "0", "cooldown": 100, "effects": [ { "remove_buff": "b" } ] },
        "rearm": { "cast_time": "0.2", "effects": [ { "apply_buff": "b" } ] }"#;
    let rules = rot(
        "and(react.b >= 1, casts.pop >= 1)",
        r#", { "action": "pop", "when": "stacks.b >= 2" },
             { "action": "slow", "when": "casts.slow < 1" },
             { "action": "rearm", "when": "and(casts.pop >= 1, casts.rearm < 1)" }"#,
    );
    let s = run(&def(EACH, extra), &rules, 10.0, EV);
    assert_eq!(times(&s, "pop"), [0.6]);
    assert_eq!(times(&s, "rearm"), [0.6]);
    assert!((times(&s, "strike")[0] - 1.3).abs() < 1e-12, "{s:?}");
    let no_pop = rot(
        "react.b >= 2",
        r#", { "action": "slow", "when": "casts.slow < 1" }"#,
    );
    let s = run(&def(EACH, extra), &no_pop, 10.0, EV);
    assert!((times(&s, "strike")[0] - 1.1).abs() < 1e-12, "{s:?}");
}

/// A seen gain under `each` perceives the live count and drops every
/// pending stack: arm at 0 (pending 0.5), zap (0.2s) lands at 0.2 with
/// `seen: "1"` → strike (`react.b >= 2`) at 0.2. Contrast `seen: "0"`:
/// zap's own stack at 0.7.
#[test]
fn each_a_seen_gain_perceives_everything() {
    let slow_zap = r#""cast_time": "0.2", "cooldown": 100"#;
    let rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 2" },
                                { "action": "arm" },
                                { "action": "zap", "when": "casts.zap < 1" } ] }"#;
    for mode in [EV, MC3] {
        let s = run(
            &seen_def(EACH, slow_zap, "on_cast", Some("1"), ""),
            rules,
            10.0,
            mode,
        );
        assert_eq!(times(&s, "strike"), [0.2], "{mode:?}");
        let s = run(
            &seen_def(EACH, slow_zap, "on_cast", Some("0"), ""),
            rules,
            10.0,
            mode,
        );
        assert!(
            (times(&s, "strike")[0] - 0.7).abs() < 1e-12,
            "{mode:?} {s:?}"
        );
    }
}

/// A `seen` application at the cap gains nothing but still ends a
/// pending reaction: with `max_stacks` 1, arm at 0 (pending 0.5), zap
/// (0.2s) lands at 0.2 with `seen: "1"`: strike (`react.b >= 1`) at 0.2,
/// under either `gains`. Contrast `seen: "0"`: a refresh is no gain, 0.5.
#[test]
fn a_seen_application_at_the_cap_ends_a_pending_reaction() {
    let slow_zap = r#""cast_time": "0.2", "cooldown": 100"#;
    let rules = r#"{ "rules": [ { "action": "strike", "when": "react.b >= 1" },
                                { "action": "arm" },
                                { "action": "zap", "when": "casts.zap < 1" } ] }"#;
    for mode in [EV, MC3] {
        for gains in [FIXED, EACH] {
            for (seen, at) in [("1", 0.2), ("0", 0.5)] {
                let d = seen_def(gains, slow_zap, "on_cast", Some(seen), "");
                let capped = d.replace(r#""max_stacks": 3"#, r#""max_stacks": 1"#);
                assert_ne!(d, capped);
                let s = run(&capped, rules, 10.0, mode);
                assert_eq!(times(&s, "strike"), [at], "{seen} {gains} {mode:?}");
            }
        }
    }
}

/// `gains` takes only `restart` or `each`.
#[test]
fn an_unknown_gains_mode_fails_closed() {
    let d = def(r#""reaction": { "mean": 0.5, "gains": "every" }"#, "");
    let err = serde_json::from_str::<SimDef>(&d)
        .expect_err("must fail")
        .to_string();
    assert!(err.contains("every"), "{err}");
}
