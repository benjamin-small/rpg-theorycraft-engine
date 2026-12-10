//! `EffectDef::Spend`: an effect list takes from a resource, as a
//! periodic tick of SimulationCraft's Void Metamorphosis drains Fury.
//! Every pin is hand-derived from the schedule in its comment, with a
//! contrast run that changes only the spend.
//!
//! The fixture: one stat (`dmg` = 100), `strike` (instant, 1 s GCD,
//! costs 40 mana, deals 100). Mana is capped at 100 with the regen and
//! start each test names.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, ResourceChange, SimEvent, SimEventKind};
use rtce::simdef::{EffectDef, Rotation, SimDef, Spend};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"],
             "pipeline": [ { "name": "hit", "expr": "dmg" } ],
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

/// The run's strike times and mana's (time, change, amount) records.
type Mana = Vec<(f64, ResourceChange, f64)>;

fn try_run(simdef: &str, rotation: &str, seconds: f64) -> Result<(Vec<f64>, Mana), String> {
    let (plan, sp) = try_compile(simdef, rotation)?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut strikes = Vec::new();
    let mut mana = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action: "strike", ..
            } => strikes.push(e.time),
            SimEventKind::ResourceChanged {
                resource: "mana",
                change,
                amount,
                ..
            } => mana.push((e.time, change, amount)),
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((strikes, mana))
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> (Vec<f64>, Mana) {
    try_run(simdef, rotation, seconds).unwrap()
}

const STRIKE: &str = r#""strike": { "cast_time": "0", "cost": { "mana": 40 }, "damage": {} }"#;

/// Mana starts full (100), no regen. `drain` (cooldown 100) casts once at
/// 0 and spends `amount`; `strike` then casts while it can afford 40.
fn drain_def(amount: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 }},
          "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
          "actions": {{
            "drain": {{ "cast_time": "0", "cooldown": 100,
                       "effects": [ {{ "spend": {{ "resource": "mana", "amount": {amount} }} }} ] }},
            {STRIKE} }},
          "damage_objective": "hit" }}"#
    )
}

const DRAIN_ROT: &str = r#"{ "rules": [ { "action": "drain" }, { "action": "strike" } ] }"#;

/// Spending 30 at 0 leaves 70: strike at 1 (30 left), then nothing it
/// can afford — one strike. Contrast, `amount: 0`: 100, strikes at 1
/// (60) and 2 (20).
#[test]
fn a_spend_lowers_the_pool_and_the_rotation_sees_it() {
    let (strikes, mana) = run(&drain_def("30"), DRAIN_ROT, 8.0);
    assert_eq!(strikes, [1.0]);
    assert_eq!(
        &mana[1..],
        [
            (0.0, ResourceChange::Cost, 70.0),
            (1.0, ResourceChange::Cost, 30.0)
        ]
    );
    let (strikes, mana) = run(&drain_def("0"), DRAIN_ROT, 8.0);
    assert_eq!(strikes, [1.0, 2.0]);
    // A spend of nothing records nothing.
    assert_eq!(
        &mana[1..],
        [
            (1.0, ResourceChange::Cost, 60.0),
            (2.0, ResourceChange::Cost, 20.0)
        ]
    );
}

/// More than the pool holds empties it and no further: 250 from 100
/// leaves 0, not −150, so with 10 / s regen strike affords 40 at 4 (and
/// 8, past a 6 s fight). Were the pool −150 it would wait until 19.
#[test]
fn a_spend_never_takes_the_pool_below_zero() {
    let def = drain_def("250").replace(r#""regen_per_sec": "0""#, r#""regen_per_sec": "10""#);
    let (strikes, mana) = run(&def, DRAIN_ROT, 6.0);
    assert_eq!(strikes, [4.0]);
    assert_eq!(mana[1], (0.0, ResourceChange::Cost, 0.0));
}

/// The pool is settled before the spend: mana starts at 0 with 10 / s
/// regen, and `drain` follows a 3 s `wait` cast, when the pool holds 30;
/// spending 20 leaves 10. Unsettled, the spend would see the 0 banked at
/// the start and take nothing (the pool would read 30).
#[test]
fn a_spend_takes_from_the_pool_settled_to_now() {
    let def = drain_def("20")
        .replace(
            r#""regen_per_sec": "0""#,
            r#""regen_per_sec": "10", "initial": "0""#,
        )
        .replace(r#""cost": { "mana": 40 }"#, r#""cost": { "mana": 1000 }"#)
        .replace(r#""max": "100""#, r#""max": "2000""#)
        .replace(
            r#""actions": {"#,
            r#""actions": { "wait": { "cast_time": "3", "cooldown": 100 },"#,
        );
    let rot = r#"{ "rules": [ { "action": "wait" }, { "action": "drain" },
                              { "action": "strike" } ] }"#;
    let (_, mana) = run(&def, rot, 5.0);
    assert_eq!(mana[1], (3.0, ResourceChange::Cost, 10.0));
}

/// An expression amount is read where the effect runs, against the pool
/// the earlier entries of the list left: `mana / 2` twice takes 100 → 50
/// → 25 (strikes: none, 25 < 40). Were the second entry to read the
/// pool before the first spend, it would take 50 more and leave 0.
#[test]
fn a_later_entry_reads_the_pool_an_earlier_spend_left() {
    let def = format!(
        r#"{{ "defaults": {{ "gcd": 1 }},
          "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
          "actions": {{
            "drain": {{ "cast_time": "0", "cooldown": 100, "effects": [
                {{ "spend": {{ "resource": "mana", "amount": "mana / 2" }} }},
                {{ "spend": {{ "resource": "mana", "amount": "mana / 2" }} }} ] }},
            {STRIKE} }},
          "damage_objective": "hit" }}"#
    );
    let (strikes, mana) = run(&def, DRAIN_ROT, 4.0);
    assert!(strikes.is_empty());
    assert_eq!(
        &mana[1..],
        [
            (0.0, ResourceChange::Cost, 50.0),
            (0.0, ResourceChange::Cost, 25.0)
        ]
    );
}

/// A periodic buff's tick (a free cast, which pays no cost) spends: a
/// 1 s `bleed` applied at 0 spends 15 a tick at 1, 2, 3, 4 (100 → 85 →
/// 70 → 55 → 40). `strike`, gated to `time >= 4.5`, then casts once at
/// 4.5 (40 → 0). Contrast, no spend on the tick: strikes at 4.5 and 5.5
/// (100 → 60 → 20).
#[test]
fn a_periodic_tick_spends() {
    let def = |amount: u32| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }},
              "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
              "actions": {{
                "open": {{ "cast_time": "0", "cooldown": 100,
                          "effects": [ {{ "apply_buff": "bleed" }} ] }},
                "tick": {{ "cast_time": "0",
                          "effects": [ {{ "spend": {{ "resource": "mana", "amount": {amount} }} }} ] }},
                {STRIKE} }},
              "buffs": {{ "bleed": {{ "duration": 4.5,
                                      "periodic": {{ "action": "tick", "period": 1 }} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "open" },
                              { "action": "strike", "when": "time >= 4.5" } ] }"#;
    let (strikes, mana) = run(&def(15), rot, 7.0);
    assert_eq!(strikes, [4.5]);
    let ticks: Vec<f64> = mana[1..5].iter().map(|m| m.2).collect();
    assert_eq!(ticks, [85.0, 70.0, 55.0, 40.0]);
    let (strikes, _) = run(&def(0), rot, 7.0);
    assert_eq!(strikes, [4.5, 5.5]);
}

/// A segment's effects spend, at its landing: a 2 s channel of two 1 s
/// segments, each taking 25, lands at 1 (75) and 2 (50); strike follows
/// at 2 (10). Contrast, segments taking 0: strike at 2 (60), 3 (20).
#[test]
fn a_segment_spends() {
    let def = |amount: u32| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }},
              "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
              "actions": {{
                "beam": {{ "cooldown": 100, "segments": [
                    {{ "duration": 1, "effects": [ {{ "spend": {{ "resource": "mana", "amount": {amount} }} }} ] }},
                    {{ "duration": 1, "effects": [ {{ "spend": {{ "resource": "mana", "amount": {amount} }} }} ] }} ] }},
                {STRIKE} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "beam" }, { "action": "strike" } ] }"#;
    let (strikes, mana) = run(&def(25), rot, 4.0);
    assert_eq!(strikes, [2.0]);
    assert_eq!(
        &mana[1..],
        [
            (1.0, ResourceChange::Cost, 75.0),
            (2.0, ResourceChange::Cost, 50.0),
            (2.0, ResourceChange::Cost, 10.0)
        ]
    );
    let (strikes, _) = run(&def(0), rot, 4.0);
    assert_eq!(strikes, [2.0, 3.0]);
}

/// A proc's effects spend: a proc on `strike`'s cast takes 30. Strike
/// at 0 (100 → 60 → 30), then nothing it can afford. Contrast, the proc
/// taking 0: strikes at 0 and 1 (60, 20).
#[test]
fn a_proc_spends() {
    let def = |amount: u32| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }},
              "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
              "actions": {{ {STRIKE} }},
              "procs": {{ "leech": {{ "trigger": "on_cast", "chance": "1",
                  "effects": [ {{ "spend": {{ "resource": "mana", "amount": {amount} }} }} ] }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "strike" } ] }"#;
    let (strikes, mana) = run(&def(30), rot, 4.0);
    assert_eq!(strikes, [0.0]);
    assert_eq!(mana[2], (0.0, ResourceChange::Cost, 30.0));
    let (strikes, _) = run(&def(0), rot, 4.0);
    assert_eq!(strikes, [0.0, 1.0]);
}

/// A spend is not a cost: `spent.mana` stays what the last rotation cast
/// paid. `finisher` (cost 40) deals `dmg × spent.mana / 40` and its
/// effects spend 30 more. The finisher at 0 reads 40 → 100 damage
/// (were the spend stamped, 30 → 75).
#[test]
fn a_spend_does_not_stamp_spent() {
    let def = r#"{ "defaults": { "gcd": 1 },
          "resources": { "mana": { "max": "100", "regen_per_sec": "0" } },
          "actions": {
            "finisher": { "cast_time": "0", "cooldown": 100, "cost": { "mana": 40 },
                          "damage": { "stats": { "dmg": "dmg * spent.mana / 40" } },
                          "effects": [ { "spend": { "resource": "mana", "amount": 30 } } ] },
            "strike": { "cast_time": "0", "cost": { "mana": 40 },
                        "damage": { "stats": { "dmg": "dmg * spent.mana / 40" } } } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "finisher" }, { "action": "strike" } ] }"#;
    let (plan, sp) = try_compile(def, rot).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 4.0 } ] }"#).unwrap();
    let r = sim::run(&plan, &sp, &build, &scenario, sim::Mode::Expected).unwrap();
    // 100 → 60 (cost) → 30 (spend): no strike affordable.
    assert_eq!(r.total.total_damage, 100.0);
    assert_eq!(r.actions["finisher"].casts, 1);
}

/// Fail closed: an unknown resource, a negative or non-finite literal, a
/// pool of units, at compile, naming the owner; a negative expression at
/// run time, naming the owner, the resource and the instant.
#[test]
fn bad_spends_fail_closed() {
    let e = try_run(
        &drain_def("30").replace(r#""resource": "mana""#, r#""resource": "rage""#),
        DRAIN_ROT,
        4.0,
    )
    .unwrap_err();
    assert!(
        e.contains("action `drain`: unknown resource `rage` in a `spend` effect"),
        "{e}"
    );
    let e = try_run(&drain_def("-1"), DRAIN_ROT, 4.0).unwrap_err();
    assert!(
        e.contains("action `drain`: `spend` of `mana` has `amount: -1`"),
        "{e}"
    );
    let units = drain_def("1").replace(
        r#""regen_per_sec": "0" }"#,
        r#""regen_per_sec": "0.1", "units": { "concurrent": 1 } }"#,
    );
    let e = try_run(&units, DRAIN_ROT, 4.0).unwrap_err();
    assert!(e.contains("a pool of discrete units"), "{e}");
    let e = try_run(&drain_def(r#""0 - 5""#), DRAIN_ROT, 4.0).unwrap_err();
    assert!(
        e.contains("action `drain`: `spend` of `mana` `amount` at t=0"),
        "{e}"
    );
    let e = try_run(&drain_def(r#""objective.hit""#), DRAIN_ROT, 4.0).unwrap_err();
    assert!(e.contains("a `spend` `amount` is evaluated where"), "{e}");
}

/// The entry round-trips, and a literal compares bitwise.
#[test]
fn a_spend_entry_parses_and_compares() {
    let e: EffectDef =
        serde_json::from_str(r#"{ "spend": { "resource": "fury", "amount": 2 } }"#).unwrap();
    let EffectDef::Spend(s) = &e else {
        panic!("{e:?}")
    };
    assert_eq!(s.resource, "fury");
    let again: EffectDef = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
    assert_eq!(e, again);
    let other: Spend = serde_json::from_str(r#"{ "resource": "fury", "amount": "2" }"#).unwrap();
    assert_ne!(*s, other);
    let e = serde_json::from_str::<EffectDef>(r#"{ "spnd": { "resource": "fury", "amount": 2 } }"#)
        .unwrap_err()
        .to_string();
    assert!(e.contains("did you mean `spend`"), "{e}");
}
