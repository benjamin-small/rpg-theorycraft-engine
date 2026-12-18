//! `BuffDef::bank`: a rolling damage bank (WoW's Ignite). Damaging
//! landings deposit a second objective from the same evaluation; the bank
//! pays out `bank / ticks left` every `period`, and a deposit pushes the
//! window out to the first tick at or after `now + duration`.
//!
//! The fixture game: `hit = 10 × event_multiplier` (crit-branched on
//! `crit`, chance `cc`, factor 2) and `dep = hit × share`, the bank's
//! objective. `bolt` (cast time 2.25, no GCD) is the only action, so with
//! `share = 0.5` and `cc = 0` it lands at 2.25, 4.5, 6.75 and 9.0, each
//! hitting for 10 and depositing 5. Every pin below is derived by hand
//! in its comment; each comes with a contrast run that changes only the
//! key under test.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, Mode, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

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

fn build(share: f64, cc: f64) -> BuildState {
    serde_json::from_str(&format!(
        r#"{{ "stats": {{ "share": {share}, "cc": {cc} }} }}"#
    ))
    .unwrap()
}

fn mc(iterations: u32, seed: u64) -> Mode {
    Mode::MonteCarlo { iterations, seed }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

/// `bolt` deposits into `ignite`, whose `bank` is `bank` (JSON) and whose
/// duration is `duration`. `stats` is bolt's damage stat overlay.
fn def(duration: &str, bank: &str, stats: &str) -> String {
    format!(
        r#"{{ "actions": {{ "bolt": {{ "cast_time": "2.25", "damage": {{ "stats": {stats} }} }} }},
             "buffs": {{ "ignite": {{ "duration": {duration}, "bank": {bank} }} }},
             "damage_objective": "hit" }}"#
    )
}

const BANK: &str = r#"{ "objective": "dep", "period": 1 }"#;
const ALWAYS: &str = r#"{ "rules": [ { "action": "bolt" } ] }"#;
const TWICE: &str = r#"{ "rules": [ { "action": "bolt", "when": "casts.bolt < 2" } ] }"#;

fn run(simdef: &str, rotation: &str, b: &BuildState, seconds: f64, mode: Mode) -> sim::SimReport {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    sim::run(&plan, &sp, b, &scenario(seconds), mode).unwrap()
}

/// Deposits of 5 at 2.25, 4.5, 6.75, 9.0; window 3, ticks every 1 from
/// 2.25 (so at 3.25, 4.25, …), fight 10s:
///
/// | t | event | n | tick | bank after |
/// |---|---|---|---|---|
/// | 2.25 | deposit, window → 5.25 | | | 5 |
/// | 3.25 | tick | 3 | 5/3 | 10/3 |
/// | 4.25 | tick | 2 | 5/3 | 5/3 |
/// | 4.5 | deposit, window → 8.25 (first tick ≥ 7.5) | | | 20/3 |
/// | 5.25 | tick | 4 | 5/3 | 5 |
/// | 6.25 | tick | 3 | 5/3 | 10/3 |
/// | 6.75 | deposit, window → 10.25 (≥ 9.75) | | | 25/3 |
/// | 7.25 | tick | 4 | 25/12 | 25/4 |
/// | 8.25 | tick | 3 | 25/12 | 25/6 |
/// | 9.0 | deposit, window → 12.25 (≥ 12) | | | 55/6 |
/// | 9.25 | tick | 4 | 55/24 | 55/8 |
///
/// The 10.25 tick is past the horizon: 55/8 = 6.875 is never dealt.
/// Ticks: 4 × 5/3 + 2 × 25/12 + 55/24 = 315/24 = 13.125; direct 4 × 10.
/// Up from 2.25 to the end: uptime 7.75 / 10.
#[test]
fn rolling_bank_schedule_is_hand_worked() {
    let r = run(
        &def("3", BANK, "{}"),
        ALWAYS,
        &build(0.5, 0.0),
        10.0,
        mc(1, 1),
    );
    let ig = &r.buffs["ignite"];
    assert!(close(ig.damage, 13.125), "bank damage {}", ig.damage);
    assert!(close(r.actions["bolt"].damage, 40.0));
    assert!(close(r.total.total_damage, 53.125));
    assert_eq!(ig.applications, 4);
    assert!(close(ig.uptime, 0.775), "uptime {}", ig.uptime);

    // Contrast: a fight long enough for every tick pays the whole 20.
    let long = run(
        &def("3", BANK, "{}"),
        ALWAYS,
        &build(0.5, 0.0),
        12.25,
        mc(1, 1),
    );
    let dealt = long.buffs["ignite"].damage;
    // 12.25s: 5 deposits (the 5th at 11.25) — the bank still holds some
    // at the end, but strictly more is dealt than at 10s.
    assert!(dealt > 13.125 + 1.0, "12.25s dealt {dealt}");
}

/// Each tick, traced: the amounts of the table above, in order, as
/// `BuffDamage` events on `ignite`.
#[test]
fn ticks_are_traced_with_their_amounts() {
    let (plan, sp) = try_compile(&def("3", BANK, "{}"), ALWAYS).unwrap();
    let mut ticks = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(10.0),
        mc(1, 1),
        0,
        |e| {
            if let SimEventKind::BuffDamage { buff, damage, .. } = e.kind {
                assert_eq!(buff, "ignite");
                ticks.push((e.time, damage));
            }
        },
    )
    .unwrap();
    let want = [
        (3.25, 5.0 / 3.0),
        (4.25, 5.0 / 3.0),
        (5.25, 5.0 / 3.0),
        (6.25, 5.0 / 3.0),
        (7.25, 25.0 / 12.0),
        (8.25, 25.0 / 12.0),
        (9.25, 55.0 / 24.0),
    ];
    assert_eq!(ticks.len(), want.len(), "ticks {ticks:?}");
    for ((t, d), (wt, wd)) in ticks.iter().zip(want) {
        assert!(
            close(*t, wt) && close(*d, wd),
            "got ({t}, {d}), want ({wt}, {wd})"
        );
    }
}

/// Two deposits (2.25, 4.5), then nothing: the window ends at 8.25 and
/// every deposit is paid in full, 10 = share × direct damage. With
/// `cc = 0.5` each hit crits or not, and its deposit must follow THAT
/// hit's sample: the bank pays exactly `0.5 ×` the direct damage on every
/// seed (10, 15 or 20 of 20, 30 or 40). Contrast: `cc` 0 and 1 pin both
/// ends (10 and 20).
#[test]
fn a_deposit_shares_its_hits_sampled_crit() {
    let d = def("3", BANK, "{}");
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..64 {
        let r = run(&d, TWICE, &build(0.5, 0.5), 20.0, mc(1, seed));
        let direct = r.actions["bolt"].damage;
        assert!(
            close(r.buffs["ignite"].damage, 0.5 * direct),
            "seed {seed}: bank {} vs direct {direct}",
            r.buffs["ignite"].damage
        );
        seen.insert(direct as u64);
    }
    assert_eq!(seen.len(), 3, "all of 20, 30, 40 occur: {seen:?}");
    let none = run(&d, TWICE, &build(0.5, 0.0), 20.0, mc(1, 1));
    assert!(close(none.buffs["ignite"].damage, 10.0));
    let all = run(&d, TWICE, &build(0.5, 1.0), 20.0, mc(1, 1));
    assert!(close(all.buffs["ignite"].damage, 20.0));
}

/// A zero deposit applies nothing: bolt's overlay sets `share` to 0, so
/// `ignite` is never up. Contrast: the same overlay at 0.5 applies it.
#[test]
fn a_zero_deposit_does_not_apply_the_buff() {
    let r = run(
        &def("3", BANK, r#"{ "share": 0 }"#),
        ALWAYS,
        &build(0.5, 0.0),
        10.0,
        mc(1, 1),
    );
    assert_eq!(r.buffs["ignite"].applications, 0);
    assert_eq!(r.buffs["ignite"].uptime, 0.0);
    assert_eq!(r.buffs["ignite"].damage, 0.0);
    let on = run(
        &def("3", BANK, r#"{ "share": 0.5 }"#),
        ALWAYS,
        &build(0.0, 0.0),
        10.0,
        mc(1, 1),
    );
    assert_eq!(on.buffs["ignite"].applications, 4);
}

/// A window shorter than one period rounds UP to the grid: duration 0.5,
/// one deposit of 5 at 2.25 pays all 5 at 3.25 (n = 1), then the buff
/// ends: up 2.25 → 3.25, uptime 1/20. Contrast: duration 3 pays 5/3 at
/// 3.25 and is up until 5.25.
#[test]
fn a_short_window_rounds_up_to_one_tick() {
    let once = r#"{ "rules": [ { "action": "bolt", "when": "casts.bolt < 1" } ] }"#;
    let short = run(
        &def("0.5", BANK, "{}"),
        once,
        &build(0.5, 0.0),
        20.0,
        mc(1, 1),
    );
    assert!(close(short.buffs["ignite"].damage, 5.0));
    assert!(close(short.buffs["ignite"].uptime, 1.0 / 20.0));
    let long = run(
        &def("3", BANK, "{}"),
        once,
        &build(0.5, 0.0),
        20.0,
        mc(1, 1),
    );
    assert!(close(long.buffs["ignite"].damage, 5.0));
    assert!(close(long.buffs["ignite"].uptime, 3.0 / 20.0));
}

/// A negative deposit fails closed, naming the buff.
#[test]
fn a_negative_deposit_fails_closed() {
    let (plan, sp) = try_compile(&def("3", BANK, "{}"), ALWAYS).unwrap();
    let e = sim::run(&plan, &sp, &build(-0.5, 0.0), &scenario(10.0), mc(1, 1)).unwrap_err();
    assert!(e.to_string().contains("ignite"), "got: {e}");
    assert!(e.to_string().contains("deposit"), "got: {e}");
}

/// EV mode refuses a bank (Monte Carlo only). Contrast: the same SimDef
/// without the bank runs in EV.
#[test]
fn ev_mode_fails_closed() {
    let (plan, sp) = try_compile(&def("3", BANK, "{}"), ALWAYS).unwrap();
    let e = sim::run(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(10.0),
        Mode::Expected,
    )
    .unwrap_err();
    assert!(e.to_string().contains("bank"), "got: {e}");
    let plain = r#"{ "actions": { "bolt": { "cast_time": "2.25", "damage": { "stats": {} } } },
                     "buffs": { "ignite": { "duration": 3 } }, "damage_objective": "hit" }"#;
    let (plan, sp) = try_compile(plain, ALWAYS).unwrap();
    sim::run(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(10.0),
        Mode::Expected,
    )
    .unwrap();
}

/// The compile-time constraints, each naming the buff.
#[test]
fn compile_rejects_what_a_bank_cannot_be() {
    let bad = |simdef: String, want: &str| {
        let e = try_compile(&simdef, ALWAYS).unwrap_err();
        assert!(
            e.contains("ignite") && e.contains(want),
            "want `{want}`, got: {e}"
        );
    };
    bad(
        def("3", r#"{ "objective": "nope", "period": 1 }"#, "{}"),
        "nope",
    );
    bad(
        def("3", r#"{ "objective": "dep", "period": 0 }"#, "{}"),
        "period",
    );
    bad(
        def("3", r#"{ "objective": "dep", "period": -1 }"#, "{}"),
        "period",
    );
    bad(
        def(
            "3",
            r#"{ "objective": "dep", "period": 1, "perod": 2 }"#,
            "{}",
        ),
        "perod",
    );
    let with = |extra: &str| {
        format!(
            r#"{{ "actions": {{ "bolt": {{ "cast_time": "2.25", "damage": {{ "stats": {{}} }} }} }},
                 "buffs": {{ "ignite": {{ "duration": 3, "bank": {BANK}, {extra} }} }},
                 "damage_objective": "hit" }}"#
        )
    };
    bad(
        with(r#""max_stacks": 2, "on_reapply": "add_refresh_all""#),
        "max_stacks",
    );
    bad(with(r#""on_reapply": "strongest""#), "on_reapply");
    bad(with(r#""tick_objective": "dep""#), "tick_objective");
    for effect in ["apply_buff", "remove_buff", "remove_stack"] {
        let d = format!(
            r#"{{ "actions": {{ "bolt": {{ "cast_time": "2.25", "damage": {{ "stats": {{}} }},
                                          "effects": [ {{ "{effect}": "ignite" }} ] }} }},
                 "buffs": {{ "ignite": {{ "duration": 3, "bank": {BANK} }} }},
                 "damage_objective": "hit" }}"#
        );
        bad(d, effect);
    }
    // Contrast: the plain bank compiles.
    try_compile(&def("3", BANK, "{}"), ALWAYS).unwrap();
}

/// A deposit never shortens the window. Duration
/// `6 − 5 × (casts.bolt >= 2)`: the first deposit (2.25) opens 2.25 → 8.25; the second (4.5)
/// asks for 4.5 + 1 = 5.5, i.e. 6.25 on the grid, and the window keeps
/// 8.25. Both 5s are paid in full by then (10), up 2.25 → 8.25: uptime
/// 6/20. Contrast (the mutation this pins): a window cut to 6.25 would
/// read 4/20.
#[test]
fn a_deposit_never_shortens_the_window() {
    let r = run(
        &def(r#""6 - 5 * (casts.bolt >= 2)""#, BANK, "{}"),
        TWICE,
        &build(0.5, 0.0),
        20.0,
        mc(1, 1),
    );
    assert!(close(r.buffs["ignite"].damage, 10.0));
    assert!(
        close(r.buffs["ignite"].uptime, 6.0 / 20.0),
        "uptime {}",
        r.buffs["ignite"].uptime
    );
}

/// A free cast (a proc's `cast_action`) deposits like it deals damage:
/// its EXPECTED value. Every bolt free-casts `spark` (same damage stats),
/// whose damage is the expected `10 × 1.5 = 15` at `cc = 0.5` and whose
/// deposit is `7.5`. Two bolts, a 20s fight, every deposit paid: the
/// bank deals exactly `0.5 ×` (bolt + spark) on every seed. Contrast: no
/// proc, and the bank is `0.5 ×` bolt alone.
#[test]
fn a_free_cast_deposits_its_expected_value() {
    let d = r#"{ "actions": { "bolt": { "cast_time": "2.25", "damage": { "stats": {} } },
                              "spark": { "cast_time": "0", "damage": { "stats": {} } } },
                 "buffs": { "ignite": { "duration": 3, "bank": { "objective": "dep", "period": 1 } } },
                 "procs": { "p": { "trigger": "on_cast", "chance": "1", "actions": ["bolt"],
                                   "effects": [ { "cast_action": "spark" } ] } },
                 "damage_objective": "hit" }"#;
    for seed in 0..16 {
        let r = run(d, TWICE, &build(0.5, 0.5), 20.0, mc(1, seed));
        let spark = r.actions["spark"].damage;
        assert!(close(spark, 30.0), "spark {spark}");
        let both = r.actions["bolt"].damage + spark;
        assert!(
            close(r.buffs["ignite"].damage, 0.5 * both),
            "seed {seed}: bank {} vs 0.5 × {both}",
            r.buffs["ignite"].damage
        );
    }
}

/// `lob` (1s cast, `travel` as given, 100s cooldown) deposits into
/// `ignite` (duration 3, period 1, `impact` the bank's extra keys); `zap`
/// (instant, damage-less, 100s cooldown) adds a stack of `m` (10s).
fn lob(travel: &str, impact: &str) -> String {
    format!(
        r#"{{ "actions": {{
                "lob": {{ "cast_time": "1", "cooldown": 100, {travel} "damage": {{ "stats": {{}} }} }},
                "zap": {{ "cast_time": "0", "cooldown": 100,
                          "effects": [ {{ "apply_buff": "m" }} ] }} }},
             "buffs": {{ "ignite": {{ "duration": 3,
                                     "bank": {{ "objective": "dep", "period": 1 {impact} }} }},
                         "m": {{ "duration": 10 }} }},
             "damage_objective": "hit" }}"#
    )
}

const TRAVEL: &str = r#""travel": 2,"#;
const SCALE: &str = r#", "impact_scale": "1 + stacks.m""#;
/// zap once lob has landed, else lob.
const LOB_ZAP: &str = r#"{ "rules": [ { "action": "zap", "when": "casts.lob >= 1" },
                                       { "action": "lob" } ] }"#;
const LOB: &str = r#"{ "rules": [ { "action": "lob" } ] }"#;

/// The report and every `ignite` tick as `(time, amount)`, 20s fight.
fn bank_ticks(simdef: &str, rotation: &str) -> (sim::SimReport, Vec<(f64, f64)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut ticks = Vec::new();
    let r = sim::run_with_events(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(20.0),
        mc(1, 1),
        0,
        |e| {
            if let SimEventKind::BuffDamage { buff, damage, .. } = e.kind {
                assert_eq!(buff, "ignite");
                ticks.push((e.time, damage));
            }
        },
    )
    .unwrap();
    (r, ticks)
}

fn assert_ticks(got: &[(f64, f64)], want: &[(f64, f64)]) {
    assert_eq!(got.len(), want.len(), "ticks {got:?}");
    for ((t, d), (wt, wd)) in got.iter().zip(want) {
        assert!(
            close(*t, *wt) && close(*d, *wd),
            "got ({t}, {d}), want ({wt}, {wd}) in {got:?}"
        );
    }
}

/// lob 0→1 (hit 10, deposit 5 measured at the landing, where `stacks.m`
/// is 0: scale 1); zap at 1 adds `m`; the impact at 3 reads scale 2 and
/// deposits 5 × 2 / 1 = 10 THEN: the window opens at 3, ticks at 4, 5, 6
/// of 10/3. Contrast, no `impact_scale`: the unscaled 5 lands at 1,
/// ticks at 2, 3, 4 of 5/3. Contrast, `impact_scale` but no zap: the
/// deposit still waits for the impact (5 at 3, ticks at 4, 5, 6 of 5/3).
#[test]
fn impact_scale_deposits_at_the_impact_rescaled() {
    let (r, ticks) = bank_ticks(&lob(TRAVEL, SCALE), LOB_ZAP);
    assert_eq!(r.actions["zap"].casts, 1);
    assert!(close(r.buffs["ignite"].damage, 10.0));
    let t = 10.0 / 3.0;
    assert_ticks(&ticks, &[(4.0, t), (5.0, t), (6.0, t)]);

    let (r, ticks) = bank_ticks(&lob(TRAVEL, ""), LOB_ZAP);
    assert!(close(r.buffs["ignite"].damage, 5.0));
    let t = 5.0 / 3.0;
    assert_ticks(&ticks, &[(2.0, t), (3.0, t), (4.0, t)]);

    let (r, ticks) = bank_ticks(&lob(TRAVEL, SCALE), LOB);
    assert!(close(r.buffs["ignite"].damage, 5.0));
    assert_ticks(&ticks, &[(4.0, t), (5.0, t), (6.0, t)]);
}

/// Without travel there is no impact: `impact_scale` changes nothing —
/// the unscaled 5 at the landing (1), ticks at 2, 3, 4, exactly as with
/// no `impact_scale`.
#[test]
fn impact_scale_leaves_a_non_travelling_cast_alone() {
    let t = 5.0 / 3.0;
    for travel in ["", r#""travel": 0,"#] {
        for scale in [SCALE, ""] {
            let (r, ticks) = bank_ticks(&lob(travel, scale), LOB_ZAP);
            assert!(close(r.buffs["ignite"].damage, 5.0));
            assert_ticks(&ticks, &[(2.0, t), (3.0, t), (4.0, t)]);
        }
    }
}

/// An impact past the horizon never happens, nor does its deposit: a 2s
/// fight (impact at 3) leaves `ignite` never up. Contrast, no
/// `impact_scale`: deposited at 1, ticks at 2 (the horizon) — 5/3.
#[test]
fn an_impact_past_the_horizon_deposits_nothing() {
    let go = |simdef: &str| {
        let (plan, sp) = try_compile(simdef, LOB_ZAP).unwrap();
        sim::run(&plan, &sp, &build(0.5, 0.0), &scenario(2.0), mc(1, 1)).unwrap()
    };
    let r = go(&lob(TRAVEL, SCALE));
    assert_eq!(r.buffs["ignite"].applications, 0);
    assert_eq!(r.buffs["ignite"].damage, 0.0);
    let r = go(&lob(TRAVEL, ""));
    assert!(close(r.buffs["ignite"].damage, 5.0 / 3.0));
}

/// `impact_scale` fails closed: an expression that does not compile
/// (naming the buff), a landing value that is not finite and > 0, and
/// a non-finite impact value (run errors naming the buff and action).
/// Contrast: `1 + stacks.m` runs (above).
#[test]
fn impact_scale_fails_closed() {
    let e = try_compile(&lob(TRAVEL, r#", "impact_scale": "1 + nope""#), LOB_ZAP).unwrap_err();
    assert!(
        e.contains("ignite") && e.contains("impact_scale"),
        "got: {e}"
    );
    for (scale, at) in [
        ("0 * stacks.m", "at the landing"),
        ("stacks.m - 1", "at the landing"),
        ("1 / (1 - stacks.m)", "at the impact"),
    ] {
        let (plan, sp) = try_compile(
            &lob(TRAVEL, &format!(r#", "impact_scale": "{scale}""#)),
            LOB_ZAP,
        )
        .unwrap();
        let e = sim::run(&plan, &sp, &build(0.5, 0.0), &scenario(20.0), mc(1, 1))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("ignite")
                && e.contains("lob")
                && e.contains("impact_scale")
                && e.contains(at),
            "{scale}: {e}"
        );
    }
}

/// `lob` (1s cast, no travel, 100s cooldown) deposits into `ignite`
/// (duration 3, period 1, `tick` the bank's extra keys); `zap` adds a
/// stack of `m`, which lasts `m_secs`.
fn ticked(m_secs: &str, tick: &str) -> String {
    format!(
        r#"{{ "actions": {{
                "lob": {{ "cast_time": "1", "cooldown": 100, "damage": {{ "stats": {{}} }} }},
                "zap": {{ "cast_time": "0", "cooldown": 100,
                          "effects": [ {{ "apply_buff": "m" }} ] }} }},
             "buffs": {{ "ignite": {{ "duration": 3,
                                     "bank": {{ "objective": "dep", "period": 1 {tick} }} }},
                         "m": {{ "duration": {m_secs} }} }},
             "damage_objective": "hit" }}"#
    )
}

const TICK_SCALE: &str = r#", "tick_scale": "1 + stacks.m""#;

/// lob lands at 1 (hit 10, deposit 5: ticks at 2, 3, 4 of 5/3 from the
/// bank); zap at 1 adds `m` until 3.5. Each tick pays its share of the
/// bank × `tick_scale` read AT the tick: 2 and 3 see `m` (× 2, 10/3),
/// 4 does not (× 1, 5/3): 25/3 in all, while the bank still drains
/// 5/3 a tick. Contrasts: `m` up through every tick (10s) pays 10/3
/// each, 10 in all; no `tick_scale` pays the unscaled 5/3 each.
#[test]
fn tick_scale_scales_each_tick_at_the_tick() {
    let (r, ticks) = bank_ticks(&ticked("2.5", TICK_SCALE), LOB_ZAP);
    assert_eq!(r.actions["zap"].casts, 1);
    let (hi, lo) = (10.0 / 3.0, 5.0 / 3.0);
    assert_ticks(&ticks, &[(2.0, hi), (3.0, hi), (4.0, lo)]);
    assert!(close(r.buffs["ignite"].damage, 25.0 / 3.0));
    assert!(close(r.total.total_damage, 10.0 + 25.0 / 3.0));

    let (r, ticks) = bank_ticks(&ticked("10", TICK_SCALE), LOB_ZAP);
    assert_ticks(&ticks, &[(2.0, hi), (3.0, hi), (4.0, hi)]);
    assert!(close(r.buffs["ignite"].damage, 10.0));

    let (r, ticks) = bank_ticks(&ticked("2.5", ""), LOB_ZAP);
    assert_ticks(&ticks, &[(2.0, lo), (3.0, lo), (4.0, lo)]);
    assert!(close(r.buffs["ignite"].damage, 5.0));
}

/// A scale of 0 deals nothing that tick but still drains it: with
/// `stacks.m` up to 3.5, `1 - stacks.m` pays 0 at 2 and 3, then the
/// last third (5/3) at 4.
#[test]
fn a_zero_tick_scale_drains_without_dealing() {
    let (r, ticks) = bank_ticks(&ticked("2.5", r#", "tick_scale": "1 - stacks.m""#), LOB_ZAP);
    assert_ticks(&ticks, &[(4.0, 5.0 / 3.0)]);
    assert!(close(r.buffs["ignite"].damage, 5.0 / 3.0));
}

/// `tick_scale` fails closed: an expression that does not compile
/// (naming the buff and the key), and a tick value that is negative or
/// not finite (a run error naming the buff, the key and the tick time):
/// `m` is gone by the first tick at 2, so `stacks.m - 1` reads -1 and
/// `1 / stacks.m` infinity there. Contrast: `1 + stacks.m` runs (above).
#[test]
fn tick_scale_fails_closed() {
    let e = try_compile(&ticked("0.5", r#", "tick_scale": "1 + nope""#), LOB_ZAP).unwrap_err();
    assert!(e.contains("ignite") && e.contains("tick_scale"), "got: {e}");
    for scale in ["stacks.m - 1", "1 / stacks.m"] {
        let (plan, sp) = try_compile(
            &ticked("0.5", &format!(r#", "tick_scale": "{scale}""#)),
            LOB_ZAP,
        )
        .unwrap();
        let e = sim::run(&plan, &sp, &build(0.5, 0.0), &scenario(20.0), mc(1, 1))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("ignite") && e.contains("tick_scale") && e.contains("t=2"),
            "{scale}: {e}"
        );
    }
}

/// The tick reads time-varying state as of the tick: with `m` up from 1
/// to 11, `buff_remaining.m` is 9, 8, 7 at the ticks at 2, 3, 4, so they
/// pay 5/3 × 9, × 8, × 7 = 40 in all.
#[test]
fn tick_scale_reads_time_varying_state_at_the_tick() {
    let (r, ticks) = bank_ticks(
        &ticked("10", r#", "tick_scale": "buff_remaining.m""#),
        LOB_ZAP,
    );
    let t = 5.0 / 3.0;
    assert_ticks(&ticks, &[(2.0, 9.0 * t), (3.0, 8.0 * t), (4.0, 7.0 * t)]);
    assert!(close(r.buffs["ignite"].damage, 40.0));
}

/// `tick_scale` may read objectives, measured at the tick:
/// `objective.dep / 5` is
/// 1 (dep = 10 × 0.5), so the ticks are the unscaled 5/3 each.
#[test]
fn tick_scale_reads_objectives_at_the_tick() {
    let (r, ticks) = bank_ticks(
        &ticked("10", r#", "tick_scale": "objective.dep / 5""#),
        LOB_ZAP,
    );
    let t = 5.0 / 3.0;
    assert_ticks(&ticks, &[(2.0, t), (3.0, t), (4.0, t)]);
    assert!(close(r.buffs["ignite"].damage, 5.0));
}

/// `lob` (1s cast, 100s cooldown) deposits 5 into `ignite` (duration 3,
/// period 1: ticks at 2, 3, 4 of 5/3), whose bank has the extra keys
/// `tick`. `spark` is a free action dealing `hit` (10) and depositing
/// nothing (its `share` overlay is 0); `free` is its extra keys. A proc
/// on spark's hits adds an independent stack of `seen` (lasting 100s),
/// and spark's own effects add one of `cast`.
fn sparked(tick: &str, free: &str) -> String {
    format!(
        r#"{{ "actions": {{
                "lob": {{ "cast_time": "1", "cooldown": 100, "damage": {{ "stats": {{}} }} }},
                "spark": {{ "cast_time": "0", "gcd": 0, {free}
                            "damage": {{ "stats": {{ "share": 0 }} }},
                            "effects": [ {{ "apply_buff": "cast" }} ] }} }},
             "buffs": {{ "ignite": {{ "duration": 3,
                                     "bank": {{ "objective": "dep", "period": 1 {tick} }} }},
                         "seen": {{ "duration": 100, "max_stacks": 0,
                                    "on_reapply": "add_independent" }},
                         "cast": {{ "duration": 100, "max_stacks": 0,
                                    "on_reapply": "add_independent" }} }},
             "procs": {{ "on_spark": {{ "trigger": "on_hit", "chance": "1",
                                        "actions": ["spark"],
                                        "effects": [ {{ "apply_buff": "seen" }} ] }} }},
             "damage_objective": "hit" }}"#
    )
}

const TICK_ACTION: &str = r#", "tick_action": "spark""#;
const FREE_PROCS: &str = r#""free_cast_procs": true,"#;

/// Each tick free-casts `tick_action` after its payout: lob lands at 1
/// (10), the bank ticks 5/3 at 2, 3 and 4, and each tick casts spark
/// (10 each, its own effects adding `cast`): 3 sparks, 10 + 5 + 30 = 45
/// in all. Contrast, no `tick_action`: no spark, 15 in all.
#[test]
fn tick_action_free_casts_at_each_tick() {
    let (r, ticks) = bank_ticks(&sparked(TICK_ACTION, ""), LOB);
    assert_ticks(
        &ticks,
        &[(2.0, 5.0 / 3.0), (3.0, 5.0 / 3.0), (4.0, 5.0 / 3.0)],
    );
    assert_eq!(r.actions["spark"].casts, 3);
    assert!(close(r.actions["spark"].damage, 30.0));
    assert_eq!(r.buffs["cast"].applications, 3);
    assert!(close(r.total.total_damage, 45.0));

    let (r, _) = bank_ticks(&sparked("", ""), LOB);
    assert!(r.actions.get("spark").is_none_or(|a| a.casts == 0));
    assert!(close(r.total.total_damage, 15.0));
}

/// The tick action's hit procs roll under `free_cast_procs`, as a
/// periodic tick's do: three `seen` stacks with it, none without.
#[test]
fn tick_action_rolls_hit_procs_with_free_cast_procs() {
    let (r, _) = bank_ticks(&sparked(TICK_ACTION, FREE_PROCS), LOB);
    assert_eq!(r.buffs["seen"].applications, 3);
    let (r, _) = bank_ticks(&sparked(TICK_ACTION, ""), LOB);
    assert_eq!(r.buffs.get("seen").map_or(0, |b| b.applications), 0);
}

/// The tick action runs after the tick is settled: its `CastStarted`
/// follows the tick's `BuffDamage` at the same instant, and on the
/// window's last tick (4) the bank has already ended (`Expired` before
/// the cast).
#[test]
fn tick_action_runs_after_the_tick_settles() {
    let (plan, sp) = try_compile(&sparked(TICK_ACTION, ""), LOB).unwrap();
    let mut seq: Vec<(f64, String)> = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(20.0),
        mc(1, 1),
        0,
        |e| match e.kind {
            SimEventKind::BuffDamage { .. } => seq.push((e.time, "tick".into())),
            SimEventKind::CastStarted {
                action: "spark",
                triggered_by,
                ..
            } => {
                assert_eq!(triggered_by, Some("ignite"));
                seq.push((e.time, "spark".into()));
            }
            SimEventKind::BuffChanged {
                buff: "ignite",
                change: sim::BuffChange::Expired,
                ..
            } => seq.push((e.time, "expired".into())),
            _ => {}
        },
    )
    .unwrap();
    let want: Vec<(f64, String)> = [
        (2.0, "tick"),
        (2.0, "spark"),
        (3.0, "tick"),
        (3.0, "spark"),
        (4.0, "tick"),
        (4.0, "expired"),
        (4.0, "spark"),
    ]
    .into_iter()
    .map(|(t, s)| (t, s.to_string()))
    .collect();
    assert_eq!(seq, want);
}

/// `tick_action` fails closed at compile, naming the buff: an unknown
/// action, and a segmented one (a free cast can't run segments).
#[test]
fn tick_action_fails_closed() {
    let e = try_compile(&sparked(r#", "tick_action": "sprak""#, ""), LOB).unwrap_err();
    assert!(e.contains("ignite") && e.contains("sprak"), "got: {e}");
    let seg = sparked(TICK_ACTION, "")
        .replace(r#""cast_time": "0", "gcd": 0, "#, r#""gcd": 0, "#)
        .replace(
            r#""damage": { "stats": { "share": 0 } },"#,
            r#""segments": [ { "duration": 1, "damage": { "stats": { "share": 0 } } } ],"#,
        );
    let e = try_compile(&seg, LOB).unwrap_err();
    assert!(e.contains("ignite") && e.contains("segmented"), "got: {e}");
}

/// The rotation decides after a tick action, as after a periodic tick:
/// spark gains 1 `charge`, and `zap` (100s cooldown) waits for it, so it
/// is cast at the first tick, 2. Contrast, no `tick_action`: no charge,
/// no zap.
#[test]
fn the_rotation_decides_after_a_tick_action() {
    let def = sparked(TICK_ACTION, r#""gain": { "charge": 1 },"#).replace(
        r#""damage_objective""#,
        r#""resources": { "charge": { "max": "10", "initial": "0", "regen_per_sec": "0" } },
           "damage_objective""#,
    );
    let def = def.replace(
        r#""lob": {"#,
        r#""zap": { "cast_time": "0", "cooldown": 100 },
           "lob": {"#,
    );
    let rot = r#"{ "rules": [ { "action": "zap", "when": "charge >= 1" },
                              { "action": "lob" } ] }"#;
    let (plan, sp) = try_compile(&def, rot).unwrap();
    let mut zaps = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(20.0),
        mc(1, 1),
        0,
        |e| {
            if let SimEventKind::CastStarted { action: "zap", .. } = e.kind {
                zaps.push(e.time);
            }
        },
    )
    .unwrap();
    assert_eq!(zaps, vec![2.0]);

    let no_tick = def.replace(TICK_ACTION, "");
    let (plan, sp) = try_compile(&no_tick, rot).unwrap();
    let r = sim::run(&plan, &sp, &build(0.5, 0.0), &scenario(20.0), mc(1, 1)).unwrap();
    assert!(r.actions.get("zap").is_none_or(|a| a.casts == 0));
}

/// A bank buff's `expire_action` runs when its last tick closes the
/// window, after the payout and the expiry. `bolt` twice (2.25, 4.5),
/// 5 deposited each: the window ends on the 8.25 tick (as in
/// `rolling_bank_schedule_is_hand_worked`), every tick 5/3, so all 10 is
/// paid. At 8.25, in order: the last 5/3, `ignite` expired, then `boom`
/// cast by `ignite`, dealing 10 (its `share` 0 deposits nothing). A
/// 10 s fight. Contrast without the key: no `boom`, the same payout.
/// With a `tick_action` (`spark`) as well, the tick's cast comes first,
/// then the end's.
#[test]
fn the_last_tick_casts_the_expire_action_after_paying_and_expiring() {
    let def = |bank: &str, extra: &str| {
        format!(
            r#"{{ "actions": {{
                "bolt": {{ "cast_time": "2.25", "damage": {{ "stats": {{}} }} }},
                "spark": {{ "cast_time": "0" }},
                "boom": {{ "cast_time": "0", "damage": {{ "stats": {{ "share": 0 }} }} }} }},
              "buffs": {{ "ignite": {{ "duration": 3, "bank": {bank} {extra} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let go_with = |bank: &str, extra: &str| {
        let (plan, sp) = try_compile(&def(bank, extra), TWICE).unwrap();
        let b = build(0.5, 0.0);
        let s = scenario(10.0);
        let mut seq: Vec<(f64, String)> = Vec::new();
        let r = sim::run_with_events(&plan, &sp, &b, &s, mc(1, 1), 0, |e| match e.kind {
            SimEventKind::BuffDamage { damage, .. } => {
                seq.push((e.time, format!("paid {damage:.4}")))
            }
            SimEventKind::BuffChanged {
                buff: "ignite",
                change,
                ..
            } => {
                seq.push((e.time, format!("ignite {change:?}")));
            }
            SimEventKind::CastStarted {
                action: a @ ("boom" | "spark"),
                triggered_by,
                ..
            } => seq.push((e.time, format!("{a} by {}", triggered_by.unwrap_or("")))),
            _ => {}
        })
        .unwrap();
        (r, seq)
    };
    let go = |extra: &str| go_with(BANK, extra);
    let (r, seq) = go(r#", "expire_action": "boom""#);
    let tail: Vec<_> = seq
        .iter()
        .filter(|(t, _)| *t == 8.25)
        .map(|(_, s)| s.as_str())
        .collect();
    assert_eq!(
        tail,
        ["paid 1.6667", "ignite Expired", "boom by ignite"],
        "{seq:?}"
    );
    assert!(
        close(r.buffs["ignite"].damage, 10.0),
        "{}",
        r.buffs["ignite"].damage
    );
    assert!(close(r.actions["boom"].damage, 10.0));
    assert_eq!(r.actions["boom"].casts, 1);
    let (r, seq) = go("");
    assert!(!seq.iter().any(|(_, s)| s.starts_with("boom")), "{seq:?}");
    assert!(close(r.buffs["ignite"].damage, 10.0));
    assert_eq!(r.actions["boom"].casts, 0);
    // With a `tick_action` too, the last tick's own action comes first,
    // then the end's: both after the payout and the expiry.
    let ticking = r#"{ "objective": "dep", "period": 1, "tick_action": "spark" }"#;
    let (_, seq) = go_with(ticking, r#", "expire_action": "boom""#);
    let tail: Vec<_> = seq
        .iter()
        .filter(|(t, _)| *t == 8.25)
        .map(|(_, s)| s.as_str())
        .collect();
    assert_eq!(
        tail,
        [
            "paid 1.6667",
            "ignite Expired",
            "spark by ignite",
            "boom by ignite"
        ],
        "{seq:?}"
    );
}

/// `bolt` as in [`def`], plus `burst`: instant, off the GCD, depositing
/// nothing (`share` 0), cast once when `when` holds.
fn def_burst(when: &str) -> (String, String) {
    (
        r#"{ "actions": { "bolt": { "cast_time": "2.25", "damage": { "stats": {} } },
                          "burst": { "cast_time": "0", "damage": { "stats": { "share": 0 } } } },
             "buffs": { "ignite": { "duration": 3, "bank": { "objective": "dep", "period": 1 } } },
             "damage_objective": "hit" }"#
            .to_string(),
        format!(
            r#"{{ "rules": [ {{ "action": "burst", "when": "and(casts.burst < 1, {when})" }},
                             {{ "action": "bolt" }} ] }}"#
        ),
    )
}

/// `bank.<buff>` reads what the bank holds now. From the table of
/// [`rolling_bank_schedule_is_hand_worked`]: 20/3 from the 4.5 deposit
/// to the 5.25 tick, the only time it lies in (6.6, 6.7); 25/3 from the
/// 6.75 deposit, the first time it tops 8; 0 before the first deposit.
/// Each window casts `burst` once (its hit 10, depositing 0).
#[test]
fn bank_symbol_reads_the_banked_amount() {
    let b = build(0.5, 0.0);
    for when in [
        "and(bank.ignite > 6.6, bank.ignite < 6.7)",
        "bank.ignite > 8",
        "bank.ignite == 0",
    ] {
        let (s, r) = def_burst(when);
        let rep = run(&s, &r, &b, 10.0, mc(1, 1));
        assert_eq!(rep.actions["burst"].casts, 1, "{when}");
        assert!(close(rep.actions["burst"].damage, 10.0), "{when}");
    }
    // Contrast: the bank never holds more than 55/6 in 10 s.
    let (s, r) = def_burst("bank.ignite > 9.2");
    let rep = run(&s, &r, &b, 10.0, mc(1, 1));
    assert!(rep.actions.get("burst").is_none_or(|a| a.casts == 0));
}

/// `bank.<name>` resolves only for a grid bank: a buff with no bank, a
/// `"dot"` window or no such buff is an unknown identifier.
#[test]
fn bank_symbol_needs_a_grid_bank() {
    let (s, r) = def_burst("bank.nothing > 1");
    let e = try_compile(&s, &r).unwrap_err();
    assert!(e.contains("bank.nothing"), "{e}");
    let dot = s.replace(r#""period": 1 }"#, r#""period": 1, "window": "dot" }"#);
    let e = try_compile(&dot, &r.replace("bank.nothing", "bank.ignite")).unwrap_err();
    assert!(e.contains("bank.ignite"), "{e}");
}

/// When `burst` starts, under `rotation` on [`def_burst`]'s simdef (one
/// run of `seconds`), or `None` if it never does.
fn burst_start(rotation: &str, seconds: f64) -> Option<f64> {
    let (s, _) = def_burst("true");
    let (plan, sp) = try_compile(&s, rotation).unwrap();
    let mut at = None;
    sim::run_with_events(
        &plan,
        &sp,
        &build(0.5, 0.0),
        &scenario(seconds),
        mc(1, 1),
        0,
        |e| {
            if let SimEventKind::CastStarted {
                action: "burst", ..
            } = e.kind
            {
                at.get_or_insert(e.time);
            }
        },
    )
    .unwrap();
    at
}

/// A payout wakes a rotation that reads the bank. One `bolt` (lands at
/// 2.25, deposits 5, window to 5.25) and nothing else to wake it: the
/// bank holds 5 until the 3.25 tick pays 5/3 and leaves 10/3, the first
/// time it lies in (0, 5), so `burst` starts at 3.25. Before the fix no
/// event after 2.25 asked the rotation anything and `burst` never cast.
/// Contrast: a rule reading no bank is untouched by the ticks (it waits
/// for `time > 3` with nothing to wake it, so never casts).
#[test]
fn a_payout_wakes_a_rotation_reading_the_bank() {
    let rot = |when: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "bolt", "when": "casts.bolt < 1" }},
                             {{ "action": "burst", "when": "and(casts.burst < 1, {when})" }} ] }}"#
        )
    };
    let at = burst_start(&rot("and(bank.ignite > 0, bank.ignite < 5)"), 10.0);
    assert!(at.is_some_and(|t| close(t, 3.25)), "burst at {at:?}");
    assert_eq!(burst_start(&rot("time > 3"), 10.0), None);
}

/// A grid bank's generated `bank.<buff>` name may not clash with a plan
/// stat, plan condition or resource of that literal name: the error
/// names both. Contrast: the same names with no clash compile.
#[test]
fn bank_symbol_name_clashes_fail_closed() {
    let simdef = |extra: &str| {
        format!(
            r#"{{ "actions": {{ "bolt": {{ "cast_time": "2.25", "damage": {{ "stats": {{}} }} }} }},
                 "buffs": {{ "ignite": {{ "duration": 3, "bank": {{ "objective": "dep", "period": 1 }} }} }}
                 {extra},
                 "damage_objective": "hit" }}"#
        )
    };
    let e = try_compile(
        &simdef(r#", "resources": { "bank.ignite": { "max": "10", "regen_per_sec": "0" } }"#),
        ALWAYS,
    )
    .unwrap_err();
    assert!(e.contains("bank.ignite") && e.contains("resource"), "{e}");
    assert!(e.contains("ignite"), "{e}");
    assert!(try_compile(
        &simdef(r#", "resources": { "mana": { "max": "10", "regen_per_sec": "0" } }"#),
        ALWAYS
    )
    .is_ok());

    // A plan stat literally named `bank.ignite`.
    let plan = plan::compile(
        &serde_json::from_str::<GameDef>(
            r#"{ "stats": ["share", "cc", "bank.ignite"],
                 "events": { "crit": { "chance": "cc", "factor": "2" } },
                 "pipeline": [ { "name": "hit", "expr": "10 * event_multiplier", "branched": true },
                               { "name": "dep", "expr": "hit * share" } ],
                 "objectives": ["hit", "dep"] }"#,
        )
        .unwrap(),
    )
    .unwrap();
    let sd: SimDef = serde_json::from_str(&simdef("")).unwrap();
    let rot: Rotation = serde_json::from_str(ALWAYS).unwrap();
    let e = sim::compile(&plan, &sd, &rot).unwrap_err().to_string();
    assert!(e.contains("bank.ignite") && e.contains("stat"), "{e}");
}
