//! `TickObjective::per`: a tick rate multiplied by a resource's current
//! amount, integrated exactly over the fight. Every pin is hand-derived
//! from the schedule in its comment, and each comes with a contrast run
//! that changes only the key under test.
//!
//! The fixture is a two-objective game: `hit = dmg` (the actions' damage,
//! `0` here unless stated) and `aura = rate` (`rate = 10`), which the
//! `aura` buff ticks — so a plain live tick deals `10 / s` while `aura` is
//! up, and a `per` tick `10 × amount / s`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef, TickObjective};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg", "rate"],
             "pipeline": [ { "name": "hit", "expr": "dmg" },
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

fn build(rate: f64) -> BuildState {
    serde_json::from_str(&format!(
        r#"{{ "stats": {{ "dmg": 0.0, "rate": {rate} }} }}"#
    ))
    .unwrap()
}

fn run(simdef: &str, rotation: &str, weights: &[f64], mode: sim::Mode) -> sim::SimReport {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    sim::run(&plan, &sp, &build(10.0), &scenario(weights), mode).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

/// `charges` (max 3, no regen) starts full. `open` (instant, 1s GCD)
/// applies `aura` (100s) at 0; `spend` (instant, 1s GCD, costs 1) at 1,
/// 2, 3: the pool reads 3 on [0,1), 2 on [1,2), 1 on [2,3), 0 after.
/// 10s fight: `∫ amount = 3 + 2 + 1 = 6`, so the `per` tick deals
/// `10 × 6 = 60`. Contrast, no `per`: `10 × 10 = 100`. A snapshot tick
/// with `per` (its captured 10, × the amount) is the same 60.
#[test]
fn a_per_tick_follows_costs_as_jumps() {
    let def = |tick: &str| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }},
              "resources": {{ "charges": {{ "max": "3", "regen_per_sec": "0" }} }},
              "actions": {{
                "open": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "aura" }} ] }},
                "spend": {{ "cast_time": "0", "cost": {{ "charges": 1 }} }} }},
              "buffs": {{ "aura": {{ "duration": 100.0, "tick_objective": {tick} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [
          { "action": "open", "when": "casts.open < 1" },
          { "action": "spend" } ] }"#;
    let per = run(
        &def(r#"{ "objective": "aura", "per": "charges" }"#),
        rot,
        &[10.0],
        sim::Mode::Expected,
    );
    assert_eq!(per.actions["spend"].casts, 3);
    assert!(
        close(per.buffs["aura"].damage, 60.0),
        "{}",
        per.buffs["aura"].damage
    );
    assert!(close(per.total.total_damage, 60.0));

    let plain = run(&def(r#""aura""#), rot, &[10.0], sim::Mode::Expected);
    assert!(close(plain.buffs["aura"].damage, 100.0));

    let snap = run(
        &def(r#"{ "objective": "aura", "snapshot": true, "per": "charges" }"#),
        rot,
        &[10.0],
        sim::Mode::Expected,
    );
    assert!(
        close(snap.buffs["aura"].damage, 60.0),
        "{}",
        snap.buffs["aura"].damage
    );
}

/// `charges` (max 4, regen 1/s) starts full; `drain` (instant) pays all 4
/// at 0 and applies `aura`. The pool climbs 0→4 on [0,4] and sits at the
/// cap on [4,10]: `∫ = 8 + 24 = 32`, so the tick deals `320`. Splitting
/// the fight into phases [0,2.5) and [2.5,10) refolds mid-climb (the
/// settle there splits the line): still `320`. Contrast, a sample-and-hold
/// reading (the amount at each refold held to the next) would give
/// `10 × (0 × 2.5 + 2.5 × 7.5) = 187.5`.
#[test]
fn a_per_tick_integrates_regeneration_and_the_cap_exactly() {
    let def = r#"{
          "resources": { "charges": { "max": "4", "regen_per_sec": "1" } },
          "actions": {
            "drain": { "cast_time": "0", "cost": { "charges": 4 },
                       "effects": [ { "apply_buff": "aura" } ] } },
          "buffs": { "aura": { "duration": 100.0,
                               "tick_objective": { "objective": "aura", "per": "charges" } } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "drain", "when": "casts.drain < 1" } ] }"#;
    let one = run(def, rot, &[10.0], sim::Mode::Expected);
    assert!(
        close(one.buffs["aura"].damage, 320.0),
        "{}",
        one.buffs["aura"].damage
    );
    let split = run(def, rot, &[2.5, 7.5], sim::Mode::Expected);
    assert!(
        close(split.buffs["aura"].damage, 320.0),
        "{}",
        split.buffs["aura"].damage
    );
    // The cap accounting the integral shares: capped on [4, 10].
    assert!(close(one.resources["charges"].time_capped, 6.0));
}

/// An EV `expected` buff ticks `rate × P × amount`: `cast` (1s, no cost,
/// once) fires `p` (chance 0.5) at 1, applying `aura` (100s) with `P = 0.5`
/// from then on; the pool is full at 3 throughout. 10s fight: `10 × 0.5
/// × 3 × 9 = 135`. Contrast, no `per`: `10 × 0.5 × 9 = 45`.
#[test]
fn an_expected_buff_ticks_rate_times_p_times_amount() {
    let def = |tick: &str| {
        format!(
            r#"{{ "resources": {{ "charges": {{ "max": "3", "regen_per_sec": "0" }} }},
              "actions": {{ "cast": {{ "cast_time": "1" }} }},
              "buffs": {{ "aura": {{ "duration": 100.0, "ev_uptime": "expected",
                                   "tick_objective": {tick} }} }},
              "procs": {{ "p": {{ "trigger": "on_cast", "chance": "0.5",
                                 "apply_buff": "aura" }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "cast", "when": "casts.cast < 1" } ] }"#;
    let per = run(
        &def(r#"{ "objective": "aura", "per": "charges" }"#),
        rot,
        &[10.0],
        sim::Mode::Expected,
    );
    assert!(
        close(per.buffs["aura"].damage, 135.0),
        "{}",
        per.buffs["aura"].damage
    );
    let plain = run(&def(r#""aura""#), rot, &[10.0], sim::Mode::Expected);
    assert!(
        close(plain.buffs["aura"].damage, 45.0),
        "{}",
        plain.buffs["aura"].damage
    );
}

/// Sampled gains and costs: `build` (1s) has a 50% `on_cast` proc
/// free-casting `gain_one` (+1 charge); `spend` (0.7s, costs 2) casts
/// whenever 2 are held. `aura`, applied at 0, ticks `rate = 1` per
/// charge, so its damage is `∫ amount dt` itself — rebuilt here from the
/// run's own `ResourceChanged` stream (no regen: the amount is constant
/// between changes). Both modes, each against its own trajectory: Monte
/// Carlo's sampled one (iteration 0 of a one-iteration run, whose report
/// is that iteration) and EV's accumulator one.
#[test]
fn both_modes_integrate_their_own_trajectory() {
    let def = r#"{
          "resources": { "charges": { "max": "5", "regen_per_sec": "0" } },
          "actions": {
            "open": { "cast_time": "0", "effects": [ { "apply_buff": "aura" } ] },
            "build": { "cast_time": "1" },
            "spend": { "cast_time": "0.7", "cost": { "charges": 2 } },
            "gain_one": { "cast_time": "0", "gain": { "charges": "1" } } },
          "buffs": { "aura": { "duration": 1000.0,
                               "tick_objective": { "objective": "aura", "per": "charges" } } },
          "procs": { "p": { "trigger": "on_cast", "chance": "0.5", "actions": ["build"],
                            "cast_action": "gain_one" } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [
          { "action": "open", "when": "casts.open < 1" },
          { "action": "spend" },
          { "action": "build" } ] }"#;
    let (plan, sp) = try_compile(def, rot).unwrap();
    let modes = [
        sim::Mode::Expected,
        sim::Mode::MonteCarlo {
            iterations: 1,
            seed: 7,
        },
    ];
    for mode in modes {
        let mut changes: Vec<(f64, f64)> = Vec::new();
        let report = sim::run_with_events(
            &plan,
            &sp,
            &build(1.0),
            &scenario(&[40.0]),
            mode,
            0,
            |e: SimEvent<'_>| {
                if let SimEventKind::ResourceChanged { amount, .. } = e.kind {
                    changes.push((e.time, amount));
                }
            },
        )
        .unwrap();
        let mut integral = 0.0;
        for (i, &(t, a)) in changes.iter().enumerate() {
            let next = changes.get(i + 1).map_or(40.0, |c| c.0);
            integral += a * (next - t);
        }
        assert!(
            report.actions["spend"].casts > 3,
            "{mode:?}: the pool moves"
        );
        assert!(
            close(report.buffs["aura"].damage, integral),
            "{mode:?}: tick {} vs ∫ {integral}",
            report.buffs["aura"].damage
        );
        assert!(
            integral < 5.0 * 40.0,
            "{mode:?}: below a full pool all fight"
        );
    }
}

/// `per` must name a resource: a typo gets a did-you-mean.
#[test]
fn per_must_name_a_resource() {
    let def = |per: &str| {
        format!(
            r#"{{ "resources": {{ "charges": {{ "max": "3", "regen_per_sec": "0" }} }},
              "actions": {{ "cast": {{ "cast_time": "1" }} }},
              "buffs": {{ "aura": {{ "duration": 1.0,
                  "tick_objective": {{ "objective": "aura", "per": "{per}" }} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "cast" } ] }"#;
    let e = try_compile(&def("charge"), rot).unwrap_err();
    assert!(
        e.contains("`per` names `charge`, which is not a resource — did you mean `charges`?"),
        "{e}"
    );
    let e = try_compile(&def("mana"), rot).unwrap_err();
    assert!(e.contains("expected one of: `charges`"), "{e}");
    try_compile(&def("charges"), rot).unwrap();
}

/// The object form round-trips: `per` alone serializes without
/// `snapshot`, a plain live tick still serializes to the bare name.
#[test]
fn per_round_trips_through_json() {
    let t: TickObjective =
        serde_json::from_str(r#"{ "objective": "aura", "per": "charges" }"#).unwrap();
    assert_eq!(t, TickObjective::live("aura").per("charges"));
    assert_eq!(
        serde_json::to_string(&t).unwrap(),
        r#"{"objective":"aura","per":"charges"}"#
    );
    let s = TickObjective::snapshot("aura").per("charges");
    assert_eq!(
        serde_json::to_string(&s).unwrap(),
        r#"{"objective":"aura","snapshot":true,"per":"charges"}"#
    );
    assert_eq!(
        serde_json::to_string(&TickObjective::live("aura")).unwrap(),
        r#""aura""#
    );
    let e = serde_json::from_str::<TickObjective>(r#"{ "objective": "aura", "pre": "x" }"#)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("unknown field `pre`, expected `objective`, `snapshot`, `per` or `sample`"),
        "{e}"
    );
}

/// A buff that goes up late ticks only the amount from then on: `drain`
/// (instant) empties the pool of 4 (regen 1/s) at 0, `wait` (6s) runs to
/// 6, then `open` applies `aura` (100s). The pool is at its cap of 4 from
/// 4, so `aura` ticks `10 × 4 × (10 − 6) = 160` — not the `10 × 32 = 320`
/// of the pool's whole-fight integral.
#[test]
fn a_late_buff_ticks_only_the_amount_since_it_went_up() {
    let def = r#"{
          "resources": { "charges": { "max": "4", "regen_per_sec": "1" } },
          "actions": {
            "drain": { "cast_time": "0", "cost": { "charges": 4 } },
            "wait": { "cast_time": "6" },
            "open": { "cast_time": "0", "effects": [ { "apply_buff": "aura" } ] } },
          "buffs": { "aura": { "duration": 100.0,
                               "tick_objective": { "objective": "aura", "per": "charges" } } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [
          { "action": "drain", "when": "casts.drain < 1" },
          { "action": "wait", "when": "casts.wait < 1" },
          { "action": "open", "when": "casts.open < 1" } ] }"#;
    let r = run(def, rot, &[10.0], sim::Mode::Expected);
    assert!(
        close(r.buffs["aura"].damage, 160.0),
        "{}",
        r.buffs["aura"].damage
    );
}
