//! `on_reapply: "add_async"` — asynchronous stacks (SimulationCraft's
//! `asynchronous` stack behaviour; WoW Retribution's Judgment debuff).
//! Every application adds instances with their own expiry, as
//! `add_independent` does, but a `remove_stack` SPENDS a stack without
//! ending any window: the live count is `instances − spent`, and when it
//! reaches 0 the buff ends whole, its remaining timers cleared.
//!
//! Every pin is hand-derived from the schedule in its comment, and each
//! comes with an `add_independent` contrast run that changes only the
//! policy (that policy spends by ending the earliest-expiring window).
//!
//! The fixture is a two-objective game: `hit = dmg × (1 + amp)` with
//! `dmg = 100` and `amp` a sum bucket, and `tick = 10`. The `judg` buff
//! adds `+0.1` amp PER STACK and live-ticks `tick` (10 per second per
//! stack), so its damage is `10 × ∫ stacks dt`.
//!
//! Instants (`cast_time: 0`, off the GCD) fire at whole seconds between
//! `wait` casts (`cast_time: 1`, no damage), gated on `time`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, BuffChange, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "buckets": { "amp": { "fold": "sum" } },
             "pipeline": [ { "name": "hit", "expr": "dmg * (1 + amp)" },
                           { "name": "tick", "expr": "10" } ],
             "objectives": ["hit", "tick"] }"#,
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
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
}

/// The EV report and `judg`'s `(time, stacks)` after each change.
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<(f64, usize)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut stacks = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::BuffChanged {
                buff: "judg",
                stacks: n,
                change,
                ..
            } = e.kind
            {
                if change != BuffChange::ApplicationIgnored {
                    stacks.push((e.time, n));
                }
            }
        },
    )
    .unwrap();
    (report, stacks)
}

/// A SimDef with `judg` under `policy` (18 s windows unless `duration`
/// says otherwise, up to `max_stacks`). `apply2` applies two stacks at
/// once, `apply1` one; `spend` spends one (`remove_stack`) and deals a
/// hit measured BEFORE its spend; `probe` deals a hit; `probe_sym` deals
/// one with `dmg` overridden to `100 + 1000 × stacks.judg`, so it reads
/// the sim symbol as well as the fold.
fn def(policy: &str, max_stacks: u32, duration: f64) -> String {
    format!(
        r#"{{ "actions": {{
            "apply2": {{ "cast_time": "0", "effects": [
                {{ "apply_buff": "judg" }}, {{ "apply_buff": "judg" }} ] }},
            "apply1": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "judg" }} ] }},
            "spend": {{ "cast_time": "0", "damage": {{}},
                       "effects": [ {{ "remove_stack": "judg" }} ] }},
            "probe": {{ "cast_time": "0", "damage": {{}} }},
            "probe_sym": {{ "cast_time": "0",
                           "damage": {{ "stats": {{ "dmg": "100 + 1000 * stacks.judg" }} }} }},
            "wait": {{ "cast_time": "1" }} }},
          "buffs": {{ "judg": {{ "duration": {duration}, "max_stacks": {max_stacks},
                                "on_reapply": "{policy}",
                                "contributions": [ {{ "bucket": "amp", "value": 0.1 }} ],
                                "tick_objective": "tick" }} }},
          "damage_objective": "hit" }}"#
    )
}

/// Pin 1 (the brief's first example), 30 s fight, 18 s windows, two
/// stacks per application:
///
/// - t=0  apply 2 → 2 (windows 0→18, 0→18)
/// - t=1  spend   → 1 (spent 1; both windows still run). The spend's hit
///   is measured at 2 stacks: 100 × 1.2 = 120.
/// - t=5  apply 2 → 3 (windows 5→23 ×2; 4 instances − 1 spent)
/// - t=18 the t=0 pair expires → 1 (2 instances − 1 spent)
/// - t=20 `probe` at 1 stack: 100 × 1.1 = 110; t=21 `probe_sym`:
///   (100 + 1000) × 1.1 = 1210
/// - t=23 the t=5 pair expires → 0: the buff is gone.
///
/// ∫ stacks = 2·1 + 1·4 + 3·13 + 1·5 = 50 → tick 500, avg 50/30;
/// uptime 23/30. Total 120 + 110 + 1210 + 500 = 1940.
///
/// Contrast, `add_independent`: the spend ENDS a 0→18 window, so at t=18
/// only one instance expires → 2 until 23. ∫ = 2 + 4 + 39 + 2·5 = 55
/// (tick 550), probe 100 × 1.2 = 120, probe_sym 2100 × 1.2 = 2520;
/// total 120 + 120 + 2520 + 550 = 3310. Same uptime.
#[test]
fn a_spend_keeps_every_window_and_expiries_drop_the_count() {
    let rot = r#"{ "rules": [
          { "action": "apply2", "when": "or(casts.apply2 < 1, and(time >= 5, casts.apply2 < 2))" },
          { "action": "spend", "when": "and(time >= 1, casts.spend < 1)" },
          { "action": "probe", "when": "and(time >= 20, casts.probe < 1)" },
          { "action": "probe_sym", "when": "and(time >= 21, casts.probe_sym < 1)" },
          { "action": "wait" } ] }"#;

    let (r, stacks) = run(&def("add_async", 0, 18.0), rot, 30.0);
    assert_eq!(
        stacks,
        [
            (0.0, 1),
            (0.0, 2),
            (1.0, 1),
            (5.0, 2),
            (5.0, 3),
            (18.0, 1),
            (23.0, 0)
        ]
    );
    assert_eq!(r.actions["spend"].damage, 120.0);
    assert!((r.actions["probe"].damage - 110.0).abs() < 1e-9);
    assert!((r.actions["probe_sym"].damage - 1210.0).abs() < 1e-9);
    let b = &r.buffs["judg"];
    assert!((b.damage - 500.0).abs() < 1e-9, "{}", b.damage);
    assert!(
        (b.avg_stacks - 50.0 / 30.0).abs() < 1e-12,
        "{}",
        b.avg_stacks
    );
    assert!((b.uptime - 23.0 / 30.0).abs() < 1e-12, "{}", b.uptime);
    assert_eq!(b.applications, 4);
    assert!((r.total.total_damage - 1940.0).abs() < 1e-9);

    let (r, stacks) = run(&def("add_independent", 0, 18.0), rot, 30.0);
    assert_eq!(
        stacks,
        [
            (0.0, 1),
            (0.0, 2),
            (1.0, 1),
            (5.0, 2),
            (5.0, 3),
            (18.0, 2),
            (23.0, 0)
        ]
    );
    assert!((r.actions["probe"].damage - 120.0).abs() < 1e-9);
    assert!((r.actions["probe_sym"].damage - 2520.0).abs() < 1e-9);
    let b = &r.buffs["judg"];
    assert!((b.damage - 550.0).abs() < 1e-9, "{}", b.damage);
    assert!((b.avg_stacks - 55.0 / 30.0).abs() < 1e-12);
    assert!((b.uptime - 23.0 / 30.0).abs() < 1e-12);
    assert!((r.total.total_damage - 3310.0).abs() < 1e-9);
}

/// Pin 2 (the brief's second example), 30 s fight: apply 2 at 0 (0→18
/// ×2), spends at 1 and 2 → 1, then 0: the buff ENDS at 2 and both
/// 0→18 timers are cleared, `spent` back to 0. Apply 2 at 5 → 2 (5→23
/// ×2), and the cancelled t=18 timer must not fire: the count holds 2
/// until 23. `probe` at 20: 100 × 1.2 = 120. ∫ = 2·1 + 1·1 + 2·18 = 39
/// (tick 390), uptime (2 + 18)/30 = 20/30.
///
/// Contrast, `add_independent`: spending ends windows outright, so the
/// same schedule reaches the same trajectory — the two policies AGREE
/// when every live stack is spent (the difference is pinned above and
/// in the timer-cleanup mutation this test exists to catch).
#[test]
fn spending_the_last_stack_ends_the_buff_and_clears_its_timers() {
    let rot = r#"{ "rules": [
          { "action": "apply2", "when": "or(casts.apply2 < 1, and(time >= 5, casts.apply2 < 2))" },
          { "action": "spend", "when": "or(and(time >= 1, casts.spend < 1), and(time >= 2, casts.spend < 2))" },
          { "action": "probe", "when": "and(time >= 20, casts.probe < 1)" },
          { "action": "wait" } ] }"#;
    for policy in ["add_async", "add_independent"] {
        let (r, stacks) = run(&def(policy, 0, 18.0), rot, 30.0);
        assert_eq!(
            stacks,
            [
                (0.0, 1),
                (0.0, 2),
                (1.0, 1),
                (2.0, 0),
                (5.0, 1),
                (5.0, 2),
                (23.0, 0)
            ],
            "{policy}"
        );
        assert!((r.actions["probe"].damage - 120.0).abs() < 1e-9, "{policy}");
        let b = &r.buffs["judg"];
        assert!((b.damage - 390.0).abs() < 1e-9, "{policy}: {}", b.damage);
        assert!((b.avg_stacks - 39.0 / 30.0).abs() < 1e-12, "{policy}");
        assert!((b.uptime - 20.0 / 30.0).abs() < 1e-12, "{policy}");
    }
}

/// At the cap (`max_stacks: 3`, 10 s windows, 20 s fight) `add_async`
/// does what `add_independent` does: the earliest-expiring window is
/// evicted for the new one, and the count stands. The cap is on the
/// LIVE count (`instances − spent`), not on the instance list:
///
/// - t=0 apply 2 → 2 (0→10 ×2); t=1 spend → 1 (2 instances, 1 spent)
/// - t=2 apply 2 → 2, 3 (4 instances: 10, 10, 12, 12; 1 spent). Not at
///   the cap before either: the list holds 3 then 4, the count 1 then 2.
/// - t=3 apply 1 AT the cap → a 0→10 window is evicted for 3→13: still 3
///   (10, 12, 12, 13; 1 spent)
/// - t=10 the remaining 0→10 expires → 2
/// - t=12 the 2→12 pair expires → 3 − 1 spent − … = 0: the buff ends and
///   the 3→13 timer is CLEARED with it (its stack was, in count terms,
///   the one spent at 1).
///
/// ∫ = 2·1 + 1·1 + 3·8 + 2·2 = 31 (tick 310), uptime 12/20.
///
/// Contrast, `add_independent`: the spend at 1 ends a 0→10 window, so
/// t=2 leaves 10, 12, 12 (3), t=3 evicts the 10 for 13 (still 3), t=12
/// drops the pair → 1, t=13 → 0. ∫ = 2 + 1 + 3·10 + 1 = 34, uptime
/// 13/20.
#[test]
fn at_the_cap_the_earliest_window_is_evicted_and_the_count_stands() {
    let rot = r#"{ "rules": [
          { "action": "apply2", "when": "or(casts.apply2 < 1, and(time >= 2, casts.apply2 < 2))" },
          { "action": "spend", "when": "and(time >= 1, casts.spend < 1)" },
          { "action": "apply1", "when": "and(time >= 3, casts.apply1 < 1)" },
          { "action": "wait" } ] }"#;

    let (r, stacks) = run(&def("add_async", 3, 10.0), rot, 20.0);
    assert_eq!(
        stacks,
        [
            (0.0, 1),
            (0.0, 2),
            (1.0, 1),
            (2.0, 2),
            (2.0, 3),
            (3.0, 3),
            (10.0, 2),
            (12.0, 0)
        ]
    );
    let b = &r.buffs["judg"];
    assert!((b.damage - 310.0).abs() < 1e-9, "{}", b.damage);
    assert!((b.uptime - 12.0 / 20.0).abs() < 1e-12, "{}", b.uptime);
    assert_eq!(b.applications, 5);

    let (r, stacks) = run(&def("add_independent", 3, 10.0), rot, 20.0);
    assert_eq!(
        stacks,
        [
            (0.0, 1),
            (0.0, 2),
            (1.0, 1),
            (2.0, 2),
            (2.0, 3),
            (3.0, 3),
            (12.0, 1),
            (13.0, 0)
        ]
    );
    let b = &r.buffs["judg"];
    assert!((b.damage - 340.0).abs() < 1e-9, "{}", b.damage);
    assert!((b.uptime - 13.0 / 20.0).abs() < 1e-12, "{}", b.uptime);
}

/// `remove_buff` ends every window and resets `spent`: apply 2 at 0
/// (0→18 ×2), spend at 1 → 1, `remove_buff` at 2 → 0, apply 2 at 5 → 2
/// (not 1: the spend at 1 is forgotten), 5→23. `probe` at 20: 120.
/// ∫ = 2 + 1 + 2·18 = 39, uptime 20/30.
#[test]
fn remove_buff_clears_the_windows_and_the_spent_count() {
    let d = def("add_async", 0, 18.0).replace(
        r#""wait": { "cast_time": "1" }"#,
        r#""wait": { "cast_time": "1" },
            "clear": { "cast_time": "0", "effects": [ { "remove_buff": "judg" } ] }"#,
    );
    let rot = r#"{ "rules": [
          { "action": "apply2", "when": "or(casts.apply2 < 1, and(time >= 5, casts.apply2 < 2))" },
          { "action": "spend", "when": "and(time >= 1, casts.spend < 1)" },
          { "action": "clear", "when": "and(time >= 2, casts.clear < 1)" },
          { "action": "probe", "when": "and(time >= 20, casts.probe < 1)" },
          { "action": "wait" } ] }"#;
    let (r, stacks) = run(&d, rot, 30.0);
    assert_eq!(
        stacks,
        [
            (0.0, 1),
            (0.0, 2),
            (1.0, 1),
            (2.0, 0),
            (5.0, 1),
            (5.0, 2),
            (23.0, 0)
        ]
    );
    assert!((r.actions["probe"].damage - 120.0).abs() < 1e-9);
    let b = &r.buffs["judg"];
    assert!((b.damage - 390.0).abs() < 1e-9, "{}", b.damage);
    assert!((b.uptime - 20.0 / 30.0).abs() < 1e-12);
}

/// Monte Carlo realizes the same deterministic schedule: pin 1's total
/// (1940) in both modes.
#[test]
fn monte_carlo_matches_the_expected_run() {
    let rot = r#"{ "rules": [
          { "action": "apply2", "when": "or(casts.apply2 < 1, and(time >= 5, casts.apply2 < 2))" },
          { "action": "spend", "when": "and(time >= 1, casts.spend < 1)" },
          { "action": "probe", "when": "and(time >= 20, casts.probe < 1)" },
          { "action": "probe_sym", "when": "and(time >= 21, casts.probe_sym < 1)" },
          { "action": "wait" } ] }"#;
    let (plan, sp) = try_compile(&def("add_async", 0, 18.0), rot).unwrap();
    let r = sim::run(
        &plan,
        &sp,
        &build(),
        &scenario(30.0),
        sim::Mode::MonteCarlo {
            iterations: 3,
            seed: 7,
        },
    )
    .unwrap();
    assert!(
        (r.total.total_damage - 1940.0).abs() < 1e-9,
        "{}",
        r.total.total_damage
    );
}

/// Fail closed: a SNAPSHOT tick has per-instance rates, and a spend
/// that ends no instance leaves no answer to "which rates still tick" —
/// a compile error naming the buff. `ev_uptime: expected` (one
/// probability, no stacks) rejects it like every stacking policy.
#[test]
fn add_async_rejects_a_snapshot_tick_and_expected_uptime() {
    let rot = r#"{ "rules": [ { "action": "wait" } ] }"#;
    let snap = def("add_async", 0, 18.0).replace(
        r#""tick_objective": "tick""#,
        r#""tick_objective": { "objective": "tick", "snapshot": true }"#,
    );
    let e = try_compile(&snap, rot).unwrap_err();
    assert!(e.contains("buff `judg`"), "{e}");
    assert!(e.contains("add_async"), "{e}");
    assert!(e.contains("snapshot"), "{e}");

    let expected = def("add_async", 1, 18.0).replace(
        r#""tick_objective": "tick""#,
        r#""tick_objective": "tick", "ev_uptime": "expected""#,
    );
    let e = try_compile(&expected, rot).unwrap_err();
    assert!(e.contains("buff `judg`"), "{e}");
    assert!(e.contains("ev_uptime: expected"), "{e}");
}
