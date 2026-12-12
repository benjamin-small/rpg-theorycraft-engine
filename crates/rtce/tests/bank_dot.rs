//! `BankDef::window: "dot"` (`BankWindow::Dot`): a bank that behaves as a
//! hasted SimulationCraft DoT whose reapplication rolls what is left into
//! the new one (Retribution's Expurgation), and `BankDef::period` as an
//! expression, read at each deposit and each tick.
//!
//! The fixture game is `tests/bank.rs`'s: `hit = 10 × event_multiplier`
//! and `dep = hit × share`. Here `share = 0.9`, so every `lob` (instant,
//! no GCD) hits for 10 and deposits 9 into `ignite` (duration 9). `idle`
//! (0.5 s, no damage) spaces the rotation, so a rule's `time >= x` fires
//! exactly at x. `zap` (instant) applies `fast` (100 s), which halves a
//! period written `2 / (1 + stacks.fast)`. Every pin is derived by hand
//! in its comment; each test carries a contrast run that changes only the
//! key under test (usually `window`, back to the default grid).

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, Mode, SimEventKind};
use rtce::simdef::{BankDef, BankWindow, Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["share", "cc"],
             "events": { "crit": { "chance": "cc", "factor": "2" } },
             "pipeline": [ { "name": "hit", "expr": "10 * event_multiplier", "branched": true },
                           { "name": "dep", "expr": "hit * share" } ],
             "objectives": ["hit", "dep"] }"#,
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

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "share": 0.9, "cc": 0 } }"#).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

/// `ignite` (duration `duration`) with bank `bank` (JSON), fed by `lob`.
fn def(duration: &str, bank: &str) -> String {
    format!(
        r#"{{ "actions": {{
                "lob": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
                "idle": {{ "cast_time": "0.5" }},
                "zap": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "fast" }} ] }} }},
             "buffs": {{ "ignite": {{ "duration": {duration}, "bank": {bank} }},
                         "fast": {{ "duration": 100 }} }},
             "damage_objective": "hit" }}"#
    )
}

const DOT: &str = r#"{ "objective": "dep", "period": 2, "window": "dot" }"#;
const GRID: &str = r#"{ "objective": "dep", "period": 2 }"#;
const HASTED: &str =
    r#"{ "objective": "dep", "period": "2 / (1 + stacks.fast)", "window": "dot" }"#;

/// Rules: `lob` once at 0, again at `second` (if any), `zap` once at
/// `zap` (if any), else `idle`.
fn rotation(second: Option<f64>, zap: Option<f64>) -> String {
    let mut rules = vec![r#"{ "action": "lob", "when": "casts.lob < 1" }"#.to_string()];
    if let Some(t) = second {
        rules.push(format!(
            r#"{{ "action": "lob", "when": "and(casts.lob < 2, time >= {t})" }}"#
        ));
    }
    if let Some(t) = zap {
        rules.push(format!(
            r#"{{ "action": "zap", "when": "and(casts.zap < 1, time >= {t})" }}"#
        ));
    }
    rules.push(r#"{ "action": "idle" }"#.to_string());
    format!(r#"{{ "rules": [ {} ] }}"#, rules.join(", "))
}

/// One 20 s run; `ignite`'s ticks as (time, since, damage).
fn ticks(simdef: &str, rotation: &str) -> (sim::SimReport, Vec<(f64, f64, f64)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut out = Vec::new();
    let r = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(20.0),
        Mode::MonteCarlo {
            iterations: 1,
            seed: 1,
        },
        0,
        |e| {
            if let SimEventKind::BuffDamage {
                buff,
                damage,
                since,
            } = e.kind
            {
                assert_eq!(buff, "ignite");
                out.push((e.time, since, damage));
            }
        },
    )
    .unwrap();
    (r, out)
}

fn assert_ticks(got: &[(f64, f64, f64)], want: &[(f64, f64)]) {
    assert_eq!(got.len(), want.len(), "ticks {got:?}");
    for ((t, _, d), (wt, wd)) in got.iter().zip(want) {
        assert!(
            close(*t, *wt) && close(*d, *wd),
            "got ({t}, {d}), want ({wt}, {wd}) in {got:?}"
        );
    }
}

fn run_err(simdef: &str, rotation: &str) -> String {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    sim::run(
        &plan,
        &sp,
        &build(),
        &scenario(20.0),
        Mode::MonteCarlo {
            iterations: 1,
            seed: 1,
        },
    )
    .unwrap_err()
    .to_string()
}

/// One deposit of 9 at 0, period 2, duration 9: `A = 9 × 2 / 9 = 2`.
/// Whole ticks at 2, 4, 6, 8 pay 2; the partial last tick at the end, 9,
/// pays `2 × (9 − 8) / 2 = 1` (its `since` is 8) and ends the buff:
/// 9 in all, up 0 → 9. Contrast, the grid: the window rounds up to 10
/// and five ticks pay 9/5 each.
#[test]
fn a_fresh_window_ticks_whole_then_a_partial_last_tick() {
    let (r, t) = ticks(&def("9", DOT), &rotation(None, None));
    assert_ticks(
        &t,
        &[(2.0, 2.0), (4.0, 2.0), (6.0, 2.0), (8.0, 2.0), (9.0, 1.0)],
    );
    assert!(close(t[4].1, 8.0), "partial tick since {}", t[4].1);
    assert!(close(t[0].1, 0.0), "first tick since {}", t[0].1);
    assert!(close(r.buffs["ignite"].damage, 9.0));
    assert!(close(r.buffs["ignite"].uptime, 9.0 / 20.0));
    assert_eq!(r.buffs["ignite"].applications, 1);

    let (r, t) = ticks(&def("9", GRID), &rotation(None, None));
    let g = 9.0 / 5.0;
    assert_ticks(&t, &[(2.0, g), (4.0, g), (6.0, g), (8.0, g), (10.0, g)]);
    assert!(close(r.buffs["ignite"].uptime, 10.0 / 20.0));
}

/// Deposits of 9 at 0 and 5. At 5 the pending tick (6, whole: 6 ≤ 9)
/// leaves `R = 2 × (1 + (9 − 6) / 2) = 5`; the window becomes
/// `6 + 9 = 15` (not 5 + 9 = 14, nor 9 + 9 = 18); `A = (5 + 9) /
/// (1 + (15 − 6) / 2) = 14 / 5.5 = 28/11`. Ticks 6..14 pay 28/11, the
/// partial at 15 half that: 14 after the deposit, 18 in all. Contrast,
/// the grid: 9/5 a tick to 4, then the window goes to 14 and the
/// `9 − 3.6 + 9 = 14.4` banked pay 2.88 a tick.
#[test]
fn a_redeposit_measures_the_window_from_a_whole_pending_tick() {
    let (r, t) = ticks(&def("9", DOT), &rotation(Some(5.0), None));
    let a = 28.0 / 11.0;
    assert_ticks(
        &t,
        &[
            (2.0, 2.0),
            (4.0, 2.0),
            (6.0, a),
            (8.0, a),
            (10.0, a),
            (12.0, a),
            (14.0, a),
            (15.0, a / 2.0),
        ],
    );
    assert!(close(r.buffs["ignite"].damage, 18.0));
    assert!(close(r.buffs["ignite"].uptime, 15.0 / 20.0));
    assert_eq!(r.buffs["ignite"].applications, 2);

    let (_, t) = ticks(&def("9", GRID), &rotation(Some(5.0), None));
    let g = 9.0 / 5.0;
    assert_ticks(
        &t,
        &[
            (2.0, g),
            (4.0, g),
            (6.0, 2.88),
            (8.0, 2.88),
            (10.0, 2.88),
            (12.0, 2.88),
            (14.0, 2.88),
        ],
    );
}

/// Deposits at 0 and 8.5. After the tick at 8 the pending tick is the
/// partial last one at the end, 9 (`t_p = 10 > 9`), so the old ticks had
/// left `R = 2 × (9 − 8) / 2 = 1` and the window becomes `8.5 + 9 =
/// 17.5`; the pending tick moves to `t_p = 10` (no tick at 9);
/// `A = (1 + 9) / (1 + (17.5 − 10) / 2) = 10 / 4.75 = 40/19`. Ticks at
/// 10, 12, 14, 16 pay 40/19, the partial at 17.5 pays `0.75 × 40/19`:
/// 10 after the deposit. Contrast, the grid: 1.8 a tick to 8, then the
/// 10.8 banked over 10..18, 2.16 each.
#[test]
fn a_redeposit_with_a_partial_tick_pending_measures_from_now() {
    let (r, t) = ticks(&def("9", DOT), &rotation(Some(8.5), None));
    let a = 40.0 / 19.0;
    assert_ticks(
        &t,
        &[
            (2.0, 2.0),
            (4.0, 2.0),
            (6.0, 2.0),
            (8.0, 2.0),
            (10.0, a),
            (12.0, a),
            (14.0, a),
            (16.0, a),
            (17.5, 0.75 * a),
        ],
    );
    assert!(close(t[4].1, 8.0), "the moved tick's since {}", t[4].1);
    assert!(close(r.buffs["ignite"].damage, 18.0));
    assert!(close(r.buffs["ignite"].uptime, 17.5 / 20.0));

    let (_, t) = ticks(&def("9", GRID), &rotation(Some(8.5), None));
    let g = 1.8;
    let h = 10.8 / 5.0;
    assert_ticks(
        &t,
        &[
            (2.0, g),
            (4.0, g),
            (6.0, g),
            (8.0, g),
            (10.0, h),
            (12.0, h),
            (14.0, h),
            (16.0, h),
            (18.0, h),
        ],
    );
}

/// The period, an expression, is read after each whole tick; the tick
/// already pending keeps its instant, and the per-tick amount stays
/// fixed. One deposit at 0 (`A = 2`); `zap` at 3 halves the period: the
/// tick pending at 4 (scheduled at 2) stays, then 5, 6, 7, 8 and 9 (at
/// the end, whole, the last): seven ticks of 2, 14 dealt from a 9
/// deposit. Contrast, no `zap`: 2, 4, 6, 8 and the partial 1 at 9.
#[test]
fn the_period_is_read_at_each_tick_and_the_amount_stays_fixed() {
    let (r, t) = ticks(&def("9", HASTED), &rotation(None, Some(3.0)));
    assert_eq!(r.actions["zap"].casts, 1);
    assert_ticks(
        &t,
        &[
            (2.0, 2.0),
            (4.0, 2.0),
            (5.0, 2.0),
            (6.0, 2.0),
            (7.0, 2.0),
            (8.0, 2.0),
            (9.0, 2.0),
        ],
    );
    assert!(close(r.buffs["ignite"].damage, 14.0));

    let (r, t) = ticks(&def("9", HASTED), &rotation(None, None));
    assert_ticks(
        &t,
        &[(2.0, 2.0), (4.0, 2.0), (6.0, 2.0), (8.0, 2.0), (9.0, 1.0)],
    );
    assert!(close(r.buffs["ignite"].damage, 9.0));
}

/// A redeposit counts the old ticks at the PENDING tick's period and the
/// new at the period read at the deposit. Deposit at 0; the tick at 4
/// schedules 6 (period 2); `zap` at 4.5; deposit at 5: `R = 2 × (1 + (9
/// − 6) / 2) = 5` (period 2), window `6 + 9 = 15`, `A = (5 + 9) / (1 +
/// (15 − 6) / 1) = 1.4`; ticks 6, 7, …, 15 pay 1.4 (the last at the end,
/// whole). Contrast, no `zap`: the previous test's 28/11 schedule.
#[test]
fn a_redeposit_divides_over_the_period_read_then() {
    let (r, t) = ticks(&def("9", HASTED), &rotation(Some(5.0), Some(4.5)));
    let mut want = vec![(2.0, 2.0), (4.0, 2.0)];
    want.extend((6..=15).map(|k| (f64::from(k), 1.4)));
    assert_ticks(&t, &want);
    assert!(close(r.buffs["ignite"].damage, 18.0));

    let (_, t) = ticks(&def("9", HASTED), &rotation(Some(5.0), None));
    assert_eq!(t.len(), 8, "{t:?}");
    assert!(close(t[2].2, 28.0 / 11.0) && close(t[7].2, 14.0 / 11.0));
}

/// `tick_scale` scales the partial last tick too, read at that tick:
/// `1 + stacks.fast` with `zap` at 8.5 doubles only the partial at 9
/// (1 → 2): 10 in all. Contrast, no `tick_scale`: 9.
#[test]
fn tick_scale_scales_the_partial_last_tick() {
    let scaled = r#"{ "objective": "dep", "period": 2, "window": "dot",
                      "tick_scale": "1 + stacks.fast" }"#;
    let (r, t) = ticks(&def("9", scaled), &rotation(None, Some(8.5)));
    assert_ticks(
        &t,
        &[(2.0, 2.0), (4.0, 2.0), (6.0, 2.0), (8.0, 2.0), (9.0, 2.0)],
    );
    assert!(close(r.buffs["ignite"].damage, 10.0));
    let (r, _) = ticks(&def("9", DOT), &rotation(None, Some(8.5)));
    assert!(close(r.buffs["ignite"].damage, 9.0));
}

/// A `tick_action` is cast after every tick, the partial last one
/// included: five casts of `idle`'s twin `ping` for the fresh window.
/// Contrast, the grid: five as well, but at 10, not 9, for the last.
#[test]
fn tick_action_runs_after_the_partial_last_tick() {
    let with = |bank: &str| {
        def("9", bank).replace(r#""idle": {"#, r#""ping": { "cast_time": "0" }, "idle": {"#)
    };
    let dot = r#"{ "objective": "dep", "period": 2, "window": "dot", "tick_action": "ping" }"#;
    let (r, t) = ticks(&with(dot), &rotation(None, None));
    assert_eq!(r.actions["ping"].casts, 5);
    assert!(close(t[4].0, 9.0));
    let grid = r#"{ "objective": "dep", "period": 2, "tick_action": "ping" }"#;
    let (r, t) = ticks(&with(grid), &rotation(None, None));
    assert_eq!(r.actions["ping"].casts, 5);
    assert!(close(t[4].0, 10.0));
}

/// Fail-closed: an expression period on a grid bank and a period that
/// does not compile (compile errors naming the buff and `period`); a
/// period read `<= 0` at a deposit or at a tick, and a duration of 0 at
/// a deposit (run errors naming the buff and the instant). Contrasts:
/// the same expression with `window: "dot"` compiles (above), and a grid
/// bank with duration 0 runs (its window rounds up to one tick).
#[test]
fn fails_closed() {
    let e = try_compile(
        &def(
            "9",
            r#"{ "objective": "dep", "period": "2 / (1 + stacks.fast)" }"#,
        ),
        &rotation(None, None),
    )
    .unwrap_err();
    assert!(
        e.contains("ignite") && e.contains("period") && e.contains("window"),
        "got: {e}"
    );
    let e = try_compile(
        &def(
            "9",
            r#"{ "objective": "dep", "period": "1 + nope", "window": "dot" }"#,
        ),
        &rotation(None, None),
    )
    .unwrap_err();
    assert!(e.contains("ignite") && e.contains("period"), "got: {e}");
    let e = try_compile(
        &def(
            "9",
            r#"{ "objective": "dep", "period": 0, "window": "dot" }"#,
        ),
        &rotation(None, None),
    )
    .unwrap_err();
    assert!(e.contains("ignite") && e.contains("period"), "got: {e}");
    let e = try_compile(
        &def(
            "9",
            r#"{ "objective": "dep", "period": 2, "window": "roll" }"#,
        ),
        &rotation(None, None),
    )
    .unwrap_err();
    assert!(e.contains("roll"), "got: {e}");

    let zero = r#"{ "objective": "dep", "period": "2 - 2 * stacks.fast", "window": "dot" }"#;
    // The deposit at 0 reads 2; `zap` at 1; the tick at 2 reads 0.
    let e = run_err(&def("9", zero), &rotation(None, Some(1.0)));
    assert!(
        e.contains("ignite") && e.contains("period") && e.contains("t=2"),
        "got: {e}"
    );
    // `zap` before the first `lob`: the deposit at 0 reads 0.
    let first_zap = r#"{ "rules": [ { "action": "zap", "when": "casts.zap < 1" },
                                     { "action": "lob", "when": "casts.lob < 1" },
                                     { "action": "idle" } ] }"#;
    let e = run_err(&def("9", zero), first_zap);
    assert!(
        e.contains("ignite") && e.contains("period") && e.contains("t=0"),
        "got: {e}"
    );
    let e = run_err(&def("0", DOT), &rotation(None, None));
    assert!(e.contains("ignite") && e.contains("duration"), "got: {e}");
    let (r, _) = ticks(&def("0", GRID), &rotation(None, None));
    assert!(close(r.buffs["ignite"].damage, 9.0));
}

/// `window` defaults to the grid, serializes only when it is not the
/// default, and a literal `period` round-trips as the number it was.
#[test]
fn window_defaults_to_grid_and_serializes_only_when_set() {
    let b: BankDef = serde_json::from_str(GRID).unwrap();
    assert_eq!(b.window, BankWindow::Grid);
    let v = serde_json::to_value(&b).unwrap();
    assert!(v.get("window").is_none(), "{v}");
    assert_eq!(v["period"], serde_json::json!(2.0));
    let d: BankDef = serde_json::from_str(DOT).unwrap();
    assert_eq!(d.window, BankWindow::Dot);
    assert_eq!(serde_json::to_value(&d).unwrap()["window"], "dot");
    let g: BankDef =
        serde_json::from_str(r#"{ "objective": "dep", "period": 2, "window": "grid" }"#).unwrap();
    assert_eq!(g, b);
}

/// A period read after a tick that is positive but too small to move the
/// clock (`0.1 + 0.2 - 0.3`, 5.55e-17, at t=2: `2 + p == 2`) fails closed, naming the buff
/// and the instant, instead of ticking at 2 forever. Contrast: the same
/// expression without `zap` runs (ticks 2, 4, 6, 8 and the partial at 9).
#[test]
fn a_period_that_does_not_advance_the_clock_fails_closed() {
    let tiny = r#"{ "objective": "dep", "period": "2 * (1 - stacks.fast) + stacks.fast * (0.1 + 0.2 - 0.3)", "window": "dot" }"#;
    let e = run_err(&def("9", tiny), &rotation(None, Some(1.0)));
    assert!(
        e.contains("ignite") && e.contains("advance") && e.contains("t=2"),
        "got: {e}"
    );
    let (r, t) = ticks(&def("9", tiny), &rotation(None, None));
    assert_eq!(t.len(), 5, "{t:?}");
    assert!(close(r.buffs["ignite"].damage, 9.0));
}

/// The last whole tick lands EXACTLY at the window's end, not a rounding
/// error before it: deposit 9 at 0, duration 12, period 1.2 (`A` = 0.9).
/// Summed periods put the tenth tick at 11.999999999999998; it must fall
/// at 12, after the phase boundary there, so it reads phase 2's `share`
/// (1.8: `tick_scale` `objective.dep / 9` = 2) and is credited to phase
/// 2: 1.8 there, 10 + 9 × 0.9 = 18.1 in phase 1. Contrast: the boundary
/// at 12.5 leaves all ten ticks (and 0.9 each) in phase 1.
#[test]
fn the_last_whole_tick_lands_exactly_at_the_end() {
    let bank = r#"{ "objective": "dep", "period": 1.2, "window": "dot",
                    "tick_scale": "objective.dep / 9" }"#;
    let run = |first: f64| {
        let (plan, sp) = try_compile(&def("12", bank), &rotation(None, None)).unwrap();
        let sc: Scenario = serde_json::from_str(&format!(
            r#"{{ "phases": [ {{ "name": "a", "weight": {first} }},
                              {{ "name": "b", "weight": 8, "stats": {{ "share": 1.8 }} }} ] }}"#
        ))
        .unwrap();
        let mut last = (0.0, 0.0);
        let r = sim::run_with_events(
            &plan,
            &sp,
            &build(),
            &sc,
            Mode::MonteCarlo {
                iterations: 1,
                seed: 1,
            },
            0,
            |e| {
                if let SimEventKind::BuffDamage { damage, .. } = e.kind {
                    last = (e.time, damage);
                }
            },
        )
        .unwrap();
        (r, last)
    };
    let (r, last) = run(12.0);
    assert_eq!(last.0, 12.0, "last tick at {}", last.0);
    assert!(close(last.1, 1.8), "last tick paid {}", last.1);
    assert!(
        close(r.phases[0].total_damage, 18.1),
        "phase a {}",
        r.phases[0].total_damage
    );
    assert!(
        close(r.phases[1].total_damage, 1.8),
        "phase b {}",
        r.phases[1].total_damage
    );
    let (r, last) = run(12.5);
    assert!(close(last.1, 0.9) && close(r.phases[0].total_damage, 19.0));
}
