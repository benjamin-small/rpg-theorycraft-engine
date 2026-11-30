//! `TickObjective::sample`: Monte Carlo sampling of a live tick as one
//! hit per interval, each rolling its own crit from a stream of its own.
//! Every pin is hand-derived from the schedule in its comment, and each
//! comes with a contrast run that changes only the key under test.
//!
//! The fixture is a two-objective game: `hit = 10 × event_multiplier`
//! (a cast's damage, crit-branched on the plan's `crit` event, chance
//! 0.5, factor 2) and `aura = rate` (`rate = 10`), which the `minions`
//! buff ticks — so the unsampled tick deals `10 / s` while it is up. The
//! sampled hit's weight is `(u < c ? m : 1) / (1 + c (m − 1))`: with
//! `c = 0.5`, `m = 3` that is `1.5` on a crit interval and `0.5` on a
//! non-crit one.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, Mode};
use rtce::simdef::{NumOrExpr, Rotation, SimDef, TickObjective, TickSample};
use serde_json::Value;

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["rate"],
             "events": { "crit": { "chance": "0.5", "factor": "2" } },
             "pipeline": [ { "name": "hit", "expr": "10 * event_multiplier", "branched": true },
                           { "name": "aura", "expr": "rate" } ],
             "objectives": ["hit", "aura"] }"#,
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

fn scenario(weights: &[f64]) -> Scenario {
    let phases: Vec<String> = weights
        .iter()
        .enumerate()
        .map(|(i, w)| format!(r#"{{ "name": "p{i}", "weight": {w} }}"#))
        .collect();
    serde_json::from_str(&format!(r#"{{ "phases": [ {} ] }}"#, phases.join(", "))).unwrap()
}

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "rate": 10.0 } }"#).unwrap()
}

fn run(simdef: &str, rotation: &str, weights: &[f64], mode: Mode) -> sim::SimReport {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    sim::run(&plan, &sp, &build(), &scenario(weights), mode).unwrap()
}

fn mc(iterations: u32, seed: u64) -> Mode {
    Mode::MonteCarlo { iterations, seed }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

/// `summon` (instant, once) applies `minions` (100s) at 0; the buff ticks
/// `aura` with `tick` as its `tick_objective`.
fn summon_def(tick: &str) -> String {
    format!(
        r#"{{ "actions": {{
              "summon": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "minions" }} ] }} }},
            "buffs": {{ "minions": {{ "duration": 100.0, "tick_objective": {tick} }} }},
            "damage_objective": "hit" }}"#
    )
}

const SUMMON: &str = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" } ] }"#;

fn sampled(interval: &str, chance: &str, multiplier: &str) -> String {
    format!(
        r#"{{ "objective": "aura", "sample": {{ "interval": {interval},
              "crit_chance": {chance}, "crit_multiplier": {multiplier} }} }}"#
    )
}

/// EV never reads `sample`: the report is the unsampled one byte for
/// byte, even with a `crit_chance` expression that would fail closed if
/// it were evaluated (`-1 / 0` is not finite).
#[test]
fn ev_ignores_sample_bit_for_bit() {
    let plain = run(&summon_def(r#""aura""#), SUMMON, &[10.0], Mode::Expected);
    let samp = run(
        &summon_def(&sampled("1", r#""-1 / 0""#, "3")),
        SUMMON,
        &[10.0],
        Mode::Expected,
    );
    assert_eq!(format!("{plain:?}"), format!("{samp:?}"));
    assert_eq!(plain.total.total_damage, 100.0);
    // Contrast: Monte Carlo does read it, and fails closed.
    let (plan, sp) = try_compile(&summon_def(&sampled("1", r#""-1 / 0""#, "3")), SUMMON).unwrap();
    let e = sim::run(&plan, &sp, &build(), &scenario(&[10.0]), mc(1, 1)).unwrap_err();
    assert!(e.to_string().contains("sample crit_chance"), "got: {e}");
}

/// 10s, interval 1, `c = 0.5`, `m = 3`: ten whole intervals of `10`
/// expected damage, each `5` (non-crit) or `15` (crit), so one
/// iteration's total is `50 + 10 K` for `K` crit intervals — never
/// anything else. `K ~ Bin(10, 0.5)`: the mean over 4000 iterations is
/// `100 ± 4 × 10 × √(10 × 0.25 / 4000)` (`± 1.0`) and its sd `10 × √2.5 ≈
/// 15.8`. Contrast: unsampled, every iteration is exactly `100`.
#[test]
fn each_interval_is_one_crit_or_not_hit_with_mean_ev() {
    let def = summon_def(&sampled("1", "0.5", "3"));
    for seed in 0..200 {
        let r = run(&def, SUMMON, &[10.0], mc(1, seed));
        let k = (r.total.total_damage - 50.0) / 10.0;
        assert!(
            (k - k.round()).abs() < 1e-9 && (0.0..=10.0).contains(&k.round()),
            "seed {seed}: total {} is not 50 + 10 K",
            r.total.total_damage
        );
        assert_eq!(r.total.total_damage, r.buffs["minions"].damage);
    }
    let pooled = run(&def, SUMMON, &[10.0], mc(4000, 7));
    assert!(
        (pooled.total.total_damage - 100.0).abs() < 1.0,
        "mean {}",
        pooled.total.total_damage
    );
    let sd = pooled.distribution.unwrap().std * 10.0;
    assert!((sd - 15.81).abs() < 1.0, "sd {sd}");

    let plain = run(&summon_def(r#""aura""#), SUMMON, &[10.0], mc(50, 7));
    assert_eq!(plain.distribution.unwrap().std, 0.0);
    assert!(close(plain.total.total_damage, 100.0));
}

/// The degenerate rolls carry no spread: `c = 0` (every weight
/// `1 / 1`) and `c = 1` (every weight `m / m`) both give exactly the
/// unsampled `100` on every iteration.
#[test]
fn certain_rolls_reproduce_the_unsampled_tick() {
    for chance in ["0", "1"] {
        let r = run(
            &summon_def(&sampled("0.7", chance, "3")),
            SUMMON,
            &[10.0],
            mc(20, 3),
        );
        assert!(close(r.total.total_damage, 100.0), "c = {chance}");
        let sd = r.distribution.unwrap().std;
        assert!(sd < 1e-9, "c = {chance}: {sd}");
    }
}

/// Interval 3 over 10s: three whole intervals of `30` and a PARTIAL last
/// one `[9, 10)` of `10`, credited with its own roll. Each whole one is
/// `15` or `45`, the partial `5` or `15`, so a total is `45 + 30 a + {5,
/// 15}` for `a` whole crits, the mean is `100` and the variance `3 × 30²
/// × 0.25 + 10² × 0.25 = 700` (sd `26.5`, so 4000 iterations give `100 ±
/// 1.7` at 4 se). Contrast: dropping the partial interval would leave
/// totals in `{45, 75, 105, 135}` and a mean of `90`.
#[test]
fn a_partial_last_interval_credits_its_fraction_with_its_own_roll() {
    let def = summon_def(&sampled("3", "0.5", "3"));
    let (mut partial_noncrit, mut partial_crit) = (0, 0);
    for seed in 0..200 {
        let t = run(&def, SUMMON, &[10.0], mc(1, seed)).total.total_damage;
        let rest = (t - 45.0).rem_euclid(30.0);
        let a = ((t - 45.0 - rest) / 30.0).round();
        assert!((0.0..=3.0).contains(&a), "seed {seed}: total {t}");
        if close(rest, 5.0) {
            partial_noncrit += 1;
        } else if close(rest, 15.0) {
            partial_crit += 1;
        } else {
            panic!("seed {seed}: total {t} is not 45 + 30 a + {{5, 15}}");
        }
    }
    assert!(
        partial_noncrit > 50 && partial_crit > 50,
        "{partial_noncrit} / {partial_crit}"
    );
    let pooled = run(&def, SUMMON, &[10.0], mc(4000, 11));
    assert!(
        (pooled.total.total_damage - 100.0).abs() < 1.7,
        "mean {}",
        pooled.total.total_damage
    );
}

/// The tick draws from its own stream: the rotation's crit masks and
/// proc rolls are exactly the unsampled run's. `strike` (1s, crit-
/// branched) rolls the plan's crit and a 50%
/// `on_cast` proc applying `mark` (2s) — both on the iteration's main
/// generator — and `summon` applies the sampled `minions` at 0. Every
/// report field but the minions' damage and the totals it feeds is
/// byte-identical to the run without `sample`. Contrast: the minions'
/// damage itself does differ (it is sampled), and a different seed moves
/// the strike/proc fields (so the comparison is not vacuous).
#[test]
fn the_tick_stream_leaves_every_other_draw_alone() {
    let def = |tick: &str| {
        format!(
            r#"{{ "actions": {{
                  "summon": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "minions" }} ] }},
                  "strike": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                "buffs": {{ "minions": {{ "duration": 100.0, "tick_objective": {tick} }},
                            "mark": {{ "duration": 2.0 }} }},
                "procs": {{ "p": {{ "trigger": "on_cast", "chance": "0.5", "actions": ["strike"],
                                   "effects": [ {{ "apply_buff": "mark" }} ] }} }},
                "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" },
                              { "action": "strike" } ] }"#;
    let strip = |r: &sim::SimReport| {
        let mut v = serde_json::to_value(r).unwrap();
        for k in ["total", "phases", "distribution"] {
            v.as_object_mut().unwrap().remove(k);
        }
        v["buffs"]["minions"]
            .as_object_mut()
            .unwrap()
            .retain(|k, _| k != "damage" && k != "dps");
        // Shares are damage / total.
        for (_, a) in v["actions"].as_object_mut().unwrap() {
            a.as_object_mut().unwrap().remove("share");
        }
        v
    };
    let samp_def = def(&sampled("0.75", "0.3", "2.5"));
    let plain_def = def(r#""aura""#);
    for seed in [1, 2, 3] {
        let s = run(&samp_def, rot, &[20.0], mc(5, seed));
        let p = run(&plain_def, rot, &[20.0], mc(5, seed));
        assert_eq!(strip(&s), strip(&p), "seed {seed}");
        assert_ne!(
            s.buffs["minions"].damage, p.buffs["minions"].damage,
            "seed {seed}: the tick itself is sampled"
        );
        assert_eq!(
            s.actions["strike"].damage, p.actions["strike"].damage,
            "seed {seed}"
        );
    }
    let a: Value = strip(&run(&plain_def, rot, &[20.0], mc(5, 1)));
    let b: Value = strip(&run(&plain_def, rot, &[20.0], mc(5, 2)));
    assert_ne!(a, b, "the strike/proc fields do depend on the seed");
}

/// The mean is exact phase by phase: a phase boundary at 2.5 inside the
/// interval `[2, 3)` credits each side at that interval's weight. With
/// interval 1, `c = 0.5`, `m = 3`, one iteration's `p0 = 10 (w0 + w1) + 5
/// w2` with each `w ∈ {0.5, 1.5}`, so `p0 ∈ 12.5 + 5 × {0..5}`; its
/// variance is `2 × 100 × 0.25 + 25 × 0.25 = 56.25`, so 4000 iterations
/// pin the pooled phases at `25` and `75` within `± 1.0` (8 se).
/// Contrast: the unsampled split is exactly `25 / 75` on every iteration,
/// and no sampled one is.
#[test]
fn phases_split_a_sampled_interval_at_its_weight() {
    let def = summon_def(&sampled("1", "0.5", "3"));
    let pooled = run(&def, SUMMON, &[2.5, 7.5], mc(4000, 5));
    assert!(
        (pooled.phases[0].total_damage - 25.0).abs() < 1.0,
        "{}",
        pooled.phases[0].total_damage
    );
    assert!(
        (pooled.phases[1].total_damage - 75.0).abs() < 1.0,
        "{}",
        pooled.phases[1].total_damage
    );
    for seed in 0..50 {
        let r = run(&def, SUMMON, &[2.5, 7.5], mc(1, seed));
        let p0 = r.phases[0].total_damage;
        let units = (p0 - 12.5) / 5.0;
        assert!(
            (units - units.round()).abs() < 1e-9 && (0.0..=5.0).contains(&units.round()),
            "seed {seed}: p0 = {p0}"
        );
        assert!(!close(p0, 25.0), "seed {seed}");
    }
}

/// A sampled buff with `per` is a compile error; a missing field or an
/// unknown key in `sample` is a parse error; `_` annotations pass; the
/// object round-trips through serde.
#[test]
fn sample_fails_closed_on_shape_and_composition() {
    let def = r#"{
          "resources": { "charges": { "max": "3", "regen_per_sec": "0" } },
          "actions": { "summon": { "cast_time": "0", "effects": [ { "apply_buff": "minions" } ] } },
          "buffs": { "minions": { "duration": 100.0, "tick_objective": { "objective": "aura",
              "per": "charges",
              "sample": { "interval": 1, "crit_chance": 0.5, "crit_multiplier": 3 } } } },
          "damage_objective": "hit" }"#;
    let e = try_compile(def, SUMMON).unwrap_err();
    assert!(e.contains("`sample` cannot be combined with `per`"), "{e}");

    let e = serde_json::from_str::<TickObjective>(
        r#"{ "objective": "aura", "sample": { "interval": 1, "crit_chance": 0.5 } }"#,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("missing field `crit_multiplier`"), "{e}");
    let e = serde_json::from_str::<TickObjective>(
        r#"{ "objective": "aura", "sample": { "interval": 1, "crit_chance": 0.5,
             "crit_multiplier": 3, "crit_mult": 3 } }"#,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("unknown field `crit_mult`"), "{e}");

    let t: TickObjective = serde_json::from_str(
        r#"{ "objective": "aura", "sample": { "_note": "minions", "interval": 1.5,
             "crit_chance": "0.1", "crit_multiplier": 2.5 } }"#,
    )
    .unwrap();
    let want = TickObjective::live("aura").sampled(TickSample {
        interval: NumOrExpr::Num(1.5),
        crit_chance: NumOrExpr::Expr("0.1".into()),
        crit_multiplier: NumOrExpr::Num(2.5),
        count: None,
    });
    assert_eq!(t, want);
    let back: TickObjective = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
    assert_eq!(back, want);
    // Unsampled ticks still serialize to the bare name.
    assert_eq!(
        serde_json::to_value(TickObjective::live("aura")).unwrap(),
        Value::String("aura".into())
    );
}

/// `interval`, `crit_chance` and `crit_multiplier` must be positive /
/// finite at their read (Monte Carlo only).
#[test]
fn bad_sample_values_fail_closed_in_monte_carlo() {
    for (interval, mult, what) in [("0", "3", "must be > 0"), ("1", "0", "must be > 0")] {
        let (plan, sp) = try_compile(&summon_def(&sampled(interval, "0.5", mult)), SUMMON).unwrap();
        let e = sim::run(&plan, &sp, &build(), &scenario(&[10.0]), mc(1, 1)).unwrap_err();
        assert!(e.to_string().contains(what), "got: {e}");
        // EV never reads them.
        sim::run(&plan, &sp, &build(), &scenario(&[10.0]), Mode::Expected).unwrap();
    }
}

/// One iteration's total, for seeds `0..n`.
fn totals(def: &str, rot: &str, n: u64) -> Vec<f64> {
    (0..n)
        .map(|seed| run(def, rot, &[10.0], mc(1, seed)).total.total_damage)
        .collect()
}

/// Whether `t` is `base + 5 j` for an integer `j`, and the residue of
/// `j` mod 2 (so `t mod 10` against `base mod 10`).
fn fives(t: f64, base: f64) -> (bool, i64) {
    let j = (t - base) / 5.0;
    (
        (j - j.round()).abs() < 1e-9,
        (j.round() as i64).rem_euclid(2),
    )
}

/// The clock advances in FRACTIONS of an interval: `interval = 2 -
/// buff.haste`, and `hasten` (1s cast) applies `haste` at 1. Half of the
/// first 2s interval has run by then, so the rest takes 0.5s at the new
/// length: hits end at 1.5, 2.5, …, 9.5 and `[9.5, 10)` is partial. The
/// total is `15 w0 + 10 (w1 + … + w8) + 5 w9`, i.e. `50 + 15 a0 + 10 k +
/// 5 a9` — `≡ 5 (mod 10)` whenever `a0 + a9` is odd. Contrast: keeping
/// the remaining SECONDS (a hit at 2, then 3 … 9) gives `20 w0 + 10 (…)`
/// and restarting the clock at the change gives `10 w0 + 10 (…)`: both
/// are multiples of 10 on every seed.
#[test]
fn an_interval_change_finishes_the_remaining_fraction_at_the_new_length() {
    let def = r#"{ "actions": {
          "summon": { "cast_time": "0", "effects": [ { "apply_buff": "minions" } ] },
          "hasten": { "cast_time": "1", "effects": [ { "apply_buff": "haste" } ] } },
        "buffs": { "minions": { "duration": 100.0, "tick_objective": { "objective": "aura",
                      "sample": { "interval": "2 - buff.haste", "crit_chance": 0.5,
                                  "crit_multiplier": 3 } } },
                   "haste": { "duration": 100.0 } },
        "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" },
                              { "action": "hasten", "when": "casts.hasten < 1" } ] }"#;
    let mut odd = 0;
    for t in totals(def, rot, 100) {
        let (whole, parity) = fives(t, 50.0);
        assert!(whole && (50.0..=150.0).contains(&t), "total {t}");
        odd += parity;
    }
    assert!(odd > 20, "only {odd} totals ≡ 5 (mod 10)");
}

/// A REAPPLICATION of a live buff never restarts its clock: `refresh`
/// (1.5s cast) applies `flag` (0.25s, a state change that flushes the
/// tick there) and then reapplies `minions` at 1.5, 3, …, 9 under the
/// default `refresh` policy, and the intervals stay `[0, 1), [1, 2), …`:
/// totals are `50 + 10 K`. Contrast: restarting at each reapplication
/// cuts half-second stretches (`[1, 1.5)`, …) with rolls of their own,
/// and puts totals on odd multiples of 5 (mutation-checked).
#[test]
fn a_reapplication_keeps_the_clock() {
    let def = r#"{ "actions": {
          "summon": { "cast_time": "0", "effects": [ { "apply_buff": "minions" } ] },
          "refresh": { "cast_time": "1.5",
                       "effects": [ { "apply_buff": "flag" }, { "apply_buff": "minions" } ] } },
        "buffs": { "minions": { "duration": 100.0, "tick_objective": { "objective": "aura",
                      "sample": { "interval": 1, "crit_chance": 0.5, "crit_multiplier": 3 } } },
                   "flag": { "duration": 0.25 } },
        "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" },
                              { "action": "refresh" } ] }"#;
    let r = run(def, rot, &[10.0], mc(1, 0));
    assert_eq!(r.buffs["minions"].applications, 7);
    for t in totals(def, rot, 100) {
        let (whole, parity) = fives(t, 50.0);
        assert!(whole && parity == 0, "total {t}");
    }
}

/// The clock is DISCARDED when the buff falls off and restarts on a fresh
/// roll when it comes back: `minions` (2.5s) goes up at 0 and again at 5
/// (`wait`, a 5s cast). Intervals `[0,1) [1,2) [2,2.5)` and `[5,6) [6,7)
/// [7,7.5)`: four whole `{5, 15}` and two halves `{2.5, 7.5}`, so totals
/// are `25 + 10 k + 5 j` and `j = 1` puts one on a multiple of 10.
/// Contrast: a clock kept across the gap would finish `[2, 2.5)` in
/// `[5, 5.5)` on the SAME roll (`10 w`), leaving five whole intervals —
/// every total `≡ 5 (mod 10)`.
#[test]
fn a_buff_that_falls_off_restarts_its_clock() {
    let def = r#"{ "actions": {
          "summon": { "cast_time": "0", "effects": [ { "apply_buff": "minions" } ] },
          "wait": { "cast_time": "5", "effects": [ { "apply_buff": "minions" } ] } },
        "buffs": { "minions": { "duration": 2.5, "tick_objective": { "objective": "aura",
                      "sample": { "interval": 1, "crit_chance": 0.5, "crit_multiplier": 3 } } } },
        "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" },
                              { "action": "wait", "when": "casts.wait < 1" } ] }"#;
    let ev = run(def, rot, &[10.0], Mode::Expected);
    assert!(close(ev.total.total_damage, 50.0));
    let mut even = 0;
    for t in totals(def, rot, 100) {
        let (whole, parity) = fives(t, 25.0);
        assert!(whole && (25.0..=75.0).contains(&t), "total {t}");
        even += parity;
    }
    assert!(even > 20, "only {even} totals on a multiple of 10");
}

/// One roll stands for every instance: `summon` applies `minions` twice
/// at 0 (`add_refresh_all`, `max_stacks` 2), so the live rate is `20 / s`
/// and each 1s interval is `10` or `30`: totals are `100 + 20 K`. A
/// SNAPSHOT tick (each instance's captured `10`, summed) is the same set.
/// Contrast: a roll per instance would give `100 + 10 K'` with odd `K'`.
#[test]
fn stacks_and_snapshots_share_one_roll_per_interval() {
    for snapshot in ["false", "true"] {
        let def = format!(
            r#"{{ "actions": {{
                  "summon": {{ "cast_time": "0", "effects": [
                      {{ "apply_buff": "minions" }}, {{ "apply_buff": "minions" }} ] }} }},
                "buffs": {{ "minions": {{ "duration": 100.0, "max_stacks": 2,
                    "on_reapply": "add_refresh_all",
                    "tick_objective": {{ "objective": "aura", "snapshot": {snapshot},
                      "sample": {{ "interval": 1, "crit_chance": 0.5, "crit_multiplier": 3 }} }} }} }},
                "damage_objective": "hit" }}"#
        );
        let ev = run(&def, SUMMON, &[10.0], Mode::Expected);
        assert!(close(ev.total.total_damage, 200.0), "snapshot {snapshot}");
        for t in totals(&def, SUMMON, 100) {
            let k = (t - 100.0) / 20.0;
            assert!(
                (k - k.round()).abs() < 1e-9 && (0.0..=10.0).contains(&k.round()),
                "snapshot {snapshot}: total {t}"
            );
        }
    }
}

/// An `ev_uptime: expected` buff: EV ticks `rate × P` unsampled, exactly
/// as without `sample` (`10 × 0.5 × 9 = 45`); Monte Carlo plays the real
/// buff (up from 1 with probability 0.5) and samples it: a run where the
/// proc missed is `0`, one where it fired is nine intervals of `5` or
/// `15` (`45 + 10 K`), and the pooled mean is `45` within tolerance.
#[test]
fn an_expected_buff_is_sampled_only_in_monte_carlo() {
    let def = |tick: &str| {
        format!(
            r#"{{ "actions": {{ "cast": {{ "cast_time": "1" }} }},
              "buffs": {{ "minions": {{ "duration": 100.0, "ev_uptime": "expected",
                                   "tick_objective": {tick} }} }},
              "procs": {{ "p": {{ "trigger": "on_cast", "chance": "0.5",
                                 "apply_buff": "minions" }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "cast", "when": "casts.cast < 1" } ] }"#;
    let samp = def(&sampled("1", "0.5", "3"));
    let ev = run(&samp, rot, &[10.0], Mode::Expected);
    let plain = run(&def(r#""aura""#), rot, &[10.0], Mode::Expected);
    assert_eq!(format!("{ev:?}"), format!("{plain:?}"));
    assert!(close(ev.buffs["minions"].damage, 45.0));
    for t in totals(&samp, rot, 100) {
        // Proc missed: 0. Fired at 1: nine intervals [1, 2) … [9, 10).
        let m = t - 10.0 * (t / 10.0).floor();
        assert!(
            t == 0.0 || (close(m, 5.0) && (45.0..=135.0).contains(&t)),
            "total {t}"
        );
    }
    let pooled = run(&samp, rot, &[10.0], mc(4000, 3));
    // Var: the proc (0 or ~90, sd 45) dominates: se 45 / √4000 ≈ 0.71.
    assert!(
        (pooled.buffs["minions"].damage - 45.0).abs() < 3.0,
        "{}",
        pooled.buffs["minions"].damage
    );
}

/// `sample` with `count`: `{ "interval": …, "crit_chance": …,
/// "crit_multiplier": …, "count": n }`.
fn counted(interval: &str, chance: &str, multiplier: &str, count: &str) -> String {
    format!(
        r#"{{ "objective": "aura", "sample": {{ "interval": {interval},
              "crit_chance": {chance}, "crit_multiplier": {multiplier}, "count": {count} }} }}"#
    )
}

/// `count: 1` is the single hit draw for draw: the report is the one
/// without `count`, byte for byte, on every seed (the rotation's own
/// crit and proc draws ride along to make the comparison wide).
/// Contrast: `count: 2` draws twice per interval and moves the minions'
/// damage, and nothing else.
#[test]
fn count_one_is_the_single_hit_draw_for_draw() {
    let def = |tick: &str| {
        format!(
            r#"{{ "actions": {{
                  "summon": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "minions" }} ] }},
                  "strike": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                "buffs": {{ "minions": {{ "duration": 100.0, "tick_objective": {tick} }},
                            "mark": {{ "duration": 2.0 }} }},
                "procs": {{ "p": {{ "trigger": "on_cast", "chance": "0.5", "actions": ["strike"],
                                   "effects": [ {{ "apply_buff": "mark" }} ] }} }},
                "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" },
                              { "action": "strike" } ] }"#;
    let without = def(&sampled("0.75", "0.3", "2.5"));
    let one = def(&counted("0.75", "0.3", "2.5", "1"));
    let two = def(&counted("0.75", "0.3", "2.5", "2"));
    for seed in [1, 2, 3, 4] {
        let a = run(&without, rot, &[20.0], mc(5, seed));
        let b = run(&one, rot, &[20.0], mc(5, seed));
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "seed {seed}");
        let c = run(&two, rot, &[20.0], mc(5, seed));
        assert_ne!(
            a.buffs["minions"].damage, c.buffs["minions"].damage,
            "seed {seed}: two hits per interval draw differently"
        );
        assert_eq!(a.actions["strike"].damage, c.actions["strike"].damage);
        assert_eq!(a.buffs["mark"].applications, c.buffs["mark"].applications);
    }
}

/// `count: 4`, interval 1, `c = 0.5`, `m = 3`: each interval is four
/// hits of `2.5` expected damage, each `1.25` or `3.75`, so it deals
/// `10 × (4 + 2k) / 8 = 5 + 2.5 k` for `k ~ Bin(4, 0.5)` crits and a 10 s
/// total is `50 + 2.5 K`, `K ~ Bin(40, 0.5)`. Its variance is `6.25 × 40
/// × 0.25 = 62.5` (sd `7.906`, half the one-hit sd `15.81`: `1 / √4`),
/// so 4000 iterations pin the mean at `100 ± 0.5` (4 se) and the sd at
/// `7.91 ± 0.5`. A 1 s fight is ONE interval: `{5, 7.5, 10, 12.5, 15}`,
/// all five seen — the first interval already has its four draws (the
/// read after the clock starts tops them up). A count read through an
/// objective (`aura / 2.5 = 4`) plays the same draws. Contrast: one hit
/// per interval gives `{5, 15}` only and the sd `15.81`.
#[test]
fn count_hits_roll_independently_with_mean_ev() {
    let def = summon_def(&counted("1", "0.5", "3", "4"));
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..200 {
        let t = run(&def, SUMMON, &[1.0], mc(1, seed)).total.total_damage;
        let k = (t - 5.0) / 2.5;
        assert!(
            (k - k.round()).abs() < 1e-9 && (0.0..=4.0).contains(&k.round()),
            "seed {seed}: one interval dealt {t}"
        );
        seen.insert(k.round() as i64);
        let t10 = run(&def, SUMMON, &[10.0], mc(1, seed)).total.total_damage;
        let k10 = (t10 - 50.0) / 2.5;
        assert!(
            (k10 - k10.round()).abs() < 1e-9 && (0.0..=40.0).contains(&k10.round()),
            "seed {seed}: total {t10} is not 50 + 2.5 K"
        );
    }
    assert_eq!(seen.len(), 5, "every crit count of four hits: {seen:?}");
    let pooled = run(&def, SUMMON, &[10.0], mc(4000, 7));
    assert!(
        (pooled.total.total_damage - 100.0).abs() < 0.5,
        "mean {}",
        pooled.total.total_damage
    );
    let sd = pooled.distribution.as_ref().unwrap().std * 10.0;
    assert!((sd - 7.906).abs() < 0.5, "sd {sd}");
    let one = run(
        &summon_def(&sampled("1", "0.5", "3")),
        SUMMON,
        &[10.0],
        mc(4000, 7),
    );
    let sd_one = one.distribution.unwrap().std * 10.0;
    assert!((sd_one - 15.81).abs() < 1.0, "one-hit sd {sd_one}");

    let by_objective = summon_def(&counted("1", "0.5", "3", r#""objective.aura / 2.5""#));
    let read = run(&by_objective, SUMMON, &[10.0], mc(50, 9));
    let literal = run(&def, SUMMON, &[10.0], mc(50, 9));
    assert_eq!(format!("{read:?}"), format!("{literal:?}"));
    // EV ignores it, as the rest of `sample`.
    let ev = run(&def, SUMMON, &[10.0], Mode::Expected);
    let plain = run(&summon_def(r#""aura""#), SUMMON, &[10.0], Mode::Expected);
    assert_eq!(format!("{ev:?}"), format!("{plain:?}"));
}

/// A new count applies from the NEXT interval once the current one has
/// run: `count = 1 + 3 × buff.haste` and `hasten` (0.5 s cast) applies
/// `haste` half way through `[0, 1)`. That interval stays one hit (`5` or
/// `15`), the nine after are four (`5 + 2.5 k`): totals are `{5, 15} +
/// 45 + 2.5 K`, multiples of `2.5`, and an odd `K` (off the multiples of
/// 5) shows the four-hit intervals. Contrast: topping the running
/// interval up at once would credit `[0.5, 1)` at `2.5 + 1.25 k` and put
/// totals off the 2.5 grid (mutation-checked).
#[test]
fn a_count_change_applies_from_the_next_interval() {
    let def = r#"{ "actions": {
          "summon": { "cast_time": "0", "effects": [ { "apply_buff": "minions" } ] },
          "hasten": { "cast_time": "0.5", "effects": [ { "apply_buff": "haste" } ] } },
        "buffs": { "minions": { "duration": 100.0, "tick_objective": { "objective": "aura",
                      "sample": { "interval": 1, "crit_chance": 0.5, "crit_multiplier": 3,
                                  "count": "1 + 3 * buff.haste" } } },
                   "haste": { "duration": 100.0 } },
        "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "summon", "when": "casts.summon < 1" },
                              { "action": "hasten", "when": "casts.hasten < 1" } ] }"#;
    let mut off_five = 0;
    for t in totals(def, rot, 200) {
        let j = t / 2.5;
        assert!(
            (j - j.round()).abs() < 1e-9 && (50.0..=150.0).contains(&t),
            "total {t}"
        );
        off_five += (j.round() as i64).rem_euclid(2);
    }
    assert!(
        off_five > 40,
        "only {off_five} totals off the multiples of 5"
    );
}

/// `count` must be a whole number from 1 to 10000 at its read (Monte
/// Carlo only; EV never reads it), and a non-finite one fails as any
/// sample field does. `count` round-trips through serde, an absent one
/// is not serialized, and a typo'd key names it.
#[test]
fn bad_counts_fail_closed_and_count_round_trips() {
    for count in ["0", "2.5", "-1", "10001"] {
        let (plan, sp) =
            try_compile(&summon_def(&counted("1", "0.5", "3", count)), SUMMON).unwrap();
        let e = sim::run(&plan, &sp, &build(), &scenario(&[10.0]), mc(1, 1)).unwrap_err();
        assert!(
            e.to_string()
                .contains("count must be a whole number from 1 to 10000"),
            "count {count}: {e}"
        );
        sim::run(&plan, &sp, &build(), &scenario(&[10.0]), Mode::Expected).unwrap();
    }
    let (plan, sp) =
        try_compile(&summon_def(&counted("1", "0.5", "3", r#""1 / 0""#)), SUMMON).unwrap();
    let e = sim::run(&plan, &sp, &build(), &scenario(&[10.0]), mc(1, 1)).unwrap_err();
    assert!(e.to_string().contains("sample count"), "got: {e}");

    let t: TickObjective = serde_json::from_str(
        r#"{ "objective": "aura", "sample": { "interval": 1, "crit_chance": 0.5,
             "crit_multiplier": 3, "count": "objective.aura" } }"#,
    )
    .unwrap();
    assert_eq!(
        t.sample.as_ref().unwrap().count,
        Some(NumOrExpr::Expr("objective.aura".into()))
    );
    let back: TickObjective = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
    assert_eq!(back, t);
    let without: TickObjective = serde_json::from_str(
        r#"{ "objective": "aura", "sample": { "interval": 1, "crit_chance": 0.5,
             "crit_multiplier": 3 } }"#,
    )
    .unwrap();
    let v = serde_json::to_value(&without).unwrap();
    assert!(v["sample"].get("count").is_none(), "{v}");
    let e = serde_json::from_str::<TickObjective>(
        r#"{ "objective": "aura", "sample": { "interval": 1, "crit_chance": 0.5,
             "crit_multiplier": 3, "counts": 2 } }"#,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("`crit_multiplier` or `count`"), "{e}");
}
