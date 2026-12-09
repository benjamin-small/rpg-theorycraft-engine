//! `EffectDef::ExtendBuff`: a live buff's expiry pushed out without a
//! reapplication. Every pin is hand-derived from the schedule in its
//! comment, and each comes with a contrast run that changes only the
//! extension.
//!
//! The fixture is the `remove_stack` one: a one-stat game, `hit = dmg ×
//! (1 + marked)` with `dmg = 100`, where the `charge` buff drives
//! `marked` while up: a strike deals 100, or 200 with a charge up.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, BuffChange, SimEvent, SimEventKind};
use rtce::simdef::{EffectDef, ExtendBuff, Rotation, SimDef};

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

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
}

/// The EV report and `charge`'s (change, stacks) records.
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<(BuffChange, usize)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut changes = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::BuffChanged {
                buff: "charge",
                stacks,
                change,
                ..
            } = e.kind
            {
                changes.push((change, stacks));
            }
        },
    )
    .unwrap();
    (report, changes)
}

/// `mark`, `lengthen` and `strike` share a 1 s GCD. Rule order puts
/// `mark` (one cast) at 0 and `lengthen` (one cast) at 1; `strike` then
/// casts at 2..7 in an 8 s fight. The charge (2.5 s) is up 0 → 2.5;
/// `lengthen` adds `by`.
fn def(by: impl std::fmt::Display) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
            "mark": {{ "cast_time": "0", "cooldown": 100,
                      "effects": [ {{ "apply_buff": "charge" }} ] }},
            "lengthen": {{ "cast_time": "0", "cooldown": 100,
                          "effects": [ {{ "extend_buff": {{ "buff": "charge", "by": {by} }} }} ] }},
            "strike": {{ "cast_time": "0", "damage": {{}} }} }},
          "buffs": {{ "charge": {{ "duration": 2.5, "conditions": {{ "marked": 1.0 }} }} }},
          "damage_objective": "hit" }}"#
    )
}

const ROT: &str = r#"{ "rules": [ { "action": "mark" }, { "action": "lengthen" },
                                  { "action": "strike" } ] }"#;

/// Extended by 1.25 s at 1, the charge runs 0 → 3.75: strikes at 2 and
/// 3 deal 200, at 4, 5, 6 and 7 100 — 800, uptime 3.75 / 8. Contrast,
/// `by: 0`: 0 → 2.5, only the strike at 2 doubled — 700, uptime 2.5 / 8.
#[test]
fn an_extension_pushes_the_expiry_out() {
    let (r, changes) = run(&def(1.25), ROT, 8.0);
    assert_eq!(r.total.total_damage, 800.0);
    assert_eq!(r.actions["strike"].casts, 6);
    assert!((r.buffs["charge"].uptime - 3.75 / 8.0).abs() < 1e-12);
    assert_eq!(
        changes,
        [
            (BuffChange::Applied, 1),
            (BuffChange::Extended, 1),
            (BuffChange::Expired, 0)
        ]
    );
    assert_eq!(r.buffs["charge"].applications, 1);

    let (r, changes) = run(&def(0.0), ROT, 8.0);
    assert_eq!(r.total.total_damage, 700.0);
    assert!((r.buffs["charge"].uptime - 2.5 / 8.0).abs() < 1e-12);
    // A zero extension is a no-op: no record.
    assert_eq!(
        changes,
        [(BuffChange::Applied, 1), (BuffChange::Expired, 0)]
    );
}

/// `buff_remaining` reads the extended window: at 2 the charge has
/// 3.75 − 2 = 1.75 s left, so a strike gated on
/// `buff_remaining.charge > 1.5` casts at 2 (and not at 3: 0.75 left).
/// Contrast, `by: 0`: 0.5 left at 2, no strike at all.
#[test]
fn buff_remaining_reads_the_extended_window() {
    let rot = r#"{ "rules": [ { "action": "mark" }, { "action": "lengthen" },
                              { "action": "strike", "when": "buff_remaining.charge > 1.5" } ] }"#;
    let (r, _) = run(&def(1.25), rot, 8.0);
    assert_eq!(r.actions["strike"].casts, 1);
    assert_eq!(r.total.total_damage, 200.0);
    let (r, _) = run(&def(0.0), rot, 8.0);
    assert!(!r.actions.contains_key("strike") || r.actions["strike"].casts == 0);
}

/// On a buff that is down, an extension does nothing — it does not
/// apply it. `lengthen` first (at 0, charge down), then `mark` at 1
/// (1 → 3.5): strikes at 2 and 3 doubled, 4..7 not — 600 + 400 = 800
/// over strikes at 2..7, uptime 2.5 / 8, one application.
#[test]
fn an_extension_of_a_buff_that_is_down_is_a_no_op() {
    let rot = r#"{ "rules": [ { "action": "lengthen" }, { "action": "mark" },
                              { "action": "strike" } ] }"#;
    let (r, changes) = run(&def(1.25), rot, 8.0);
    assert_eq!(r.total.total_damage, 800.0);
    assert!((r.buffs["charge"].uptime - 2.5 / 8.0).abs() < 1e-12);
    assert_eq!(
        changes,
        [(BuffChange::Applied, 1), (BuffChange::Expired, 0)]
    );
}

/// Every independent instance moves: gains at 0 and 1 (2.5 s each: 0 →
/// 2.5 and 1 → 3.5), an extension of 2 at 2 makes them 4.5 and 5.5; the
/// stale expiries at 2.5 and 3.5 end nothing. Stacks 1 2 2 1 0, uptime
/// 5.5 / 8. (Extending only the first: 4.5 and 3.5, uptime 4.5 / 8.)
#[test]
fn every_independent_instance_is_extended() {
    let def = r#"{ "defaults": { "gcd": 1 }, "actions": {
            "gain": { "cast_time": "0", "effects": [ { "apply_buff": "charge" } ] },
            "lengthen": { "cast_time": "0", "cooldown": 100,
                          "effects": [ { "extend_buff": { "buff": "charge", "by": 2 } } ] } },
          "buffs": { "charge": { "duration": 2.5, "max_stacks": 3,
                                 "on_reapply": "add_independent" } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "gain", "when": "casts.gain < 2" },
                              { "action": "lengthen" } ] }"#;
    let (r, changes) = run(def, rot, 8.0);
    let stacks: Vec<usize> = changes.iter().map(|c| c.1).collect();
    assert_eq!(stacks, [1, 2, 2, 1, 0]);
    assert_eq!(changes[2].0, BuffChange::Extended);
    assert!(
        (r.buffs["charge"].uptime - 5.5 / 8.0).abs() < 1e-12,
        "{}",
        r.buffs["charge"].uptime
    );
}

/// A proc extends too, in Monte Carlo exactly as in EV when nothing
/// reads the buff: `strike` procs `lengthen_p` (always) — the first
/// strike at 1 extends the charge (0 → 2.5) to 3.75, the second at 2 to
/// 5.0, the third at 3 to 6.25, the fourth at 4 to 7.5, then 8.75 > the
/// 8 s fight: strikes at 1..7 all doubled, 1400, in both modes.
/// Contrast `by: 0`: strikes at 1 and 2 doubled, 3..7 not: 900.
#[test]
fn a_proc_extends_in_both_modes() {
    let def = |by: f64| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
                "mark": {{ "cast_time": "0", "cooldown": 100,
                          "effects": [ {{ "apply_buff": "charge" }} ] }},
                "strike": {{ "cast_time": "0", "damage": {{}} }} }},
              "buffs": {{ "charge": {{ "duration": 2.5, "conditions": {{ "marked": 1.0 }} }} }},
              "procs": {{ "lengthen_p": {{ "trigger": "on_hit", "chance": "1",
                  "effects": [ {{ "extend_buff": {{ "buff": "charge", "by": {by} }} }} ] }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "mark" }, { "action": "strike" } ] }"#;
    let (r, _) = run(&def(1.25), rot, 8.0);
    assert_eq!(r.total.total_damage, 1400.0);
    let (plan, sp) = try_compile(&def(1.25), rot).unwrap();
    let mc = sim::run(
        &plan,
        &sp,
        &build(),
        &scenario(8.0),
        sim::Mode::MonteCarlo {
            iterations: 3,
            seed: 7,
        },
    )
    .unwrap();
    assert_eq!(mc.total.total_damage, 1400.0);
    let (r, _) = run(&def(0.0), rot, 8.0);
    assert_eq!(r.total.total_damage, 900.0);
}

/// Fail closed: an unknown buff, a negative or non-finite extension, an
/// `ev_uptime: expected` target, a bank target; EV refuses a proc that
/// extends a buff the rotation reads (Monte Carlo runs it).
#[test]
fn extend_buff_fails_closed() {
    let with = |effect: &str, buffs: &str| {
        format!(
            r#"{{ "actions": {{ "hit": {{ "cast_time": "1", "damage": {{}},
                     "effects": [ {effect} ] }} }},
              "buffs": {{ {buffs} }}, "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "hit" } ] }"#;
    let plain = r#""charge": { "duration": 5.0 }"#;
    let e = try_compile(
        &with(r#"{ "extend_buff": { "buff": "chrage", "by": 1 } }"#, plain),
        rot,
    )
    .unwrap_err();
    assert_eq!(
        e,
        "action `hit`: unknown buff `chrage` in an `extend_buff` effect"
    );
    let e = try_compile(
        &with(
            r#"{ "extend_buff": { "buff": "charge", "by": -1 } }"#,
            plain,
        ),
        rot,
    )
    .unwrap_err();
    assert!(
        e.contains("action `hit`: `extend_buff` of `charge` has `by: -1`"),
        "{e}"
    );
    let e = try_compile(
        &with(
            r#"{ "extend_buff": { "buff": "charge", "by": 1, "max": 3 } }"#,
            plain,
        ),
        rot,
    )
    .unwrap_err();
    assert!(e.contains("unknown field `max`"), "{e}");
    let e = try_compile(
        &with(
            r#"{ "extend_buff": { "buff": "charge", "by": 1 } }"#,
            r#""charge": { "duration": 5.0, "ev_uptime": "expected" }"#,
        ),
        rot,
    )
    .unwrap_err();
    assert!(e.contains("`extend_buff` effect"), "{e}");
    let e = try_compile(
        &with(
            r#"{ "extend_buff": { "buff": "charge", "by": 1 } }"#,
            r#""charge": { "duration": 5.0, "bank": { "objective": "hit", "period": 1 } }"#,
        ),
        rot,
    )
    .unwrap_err();
    assert!(e.contains("extend_buff"), "{e}");

    let read = r#"{ "actions": {
            "hit": { "cast_time": "1", "damage": {},
                     "effects": [ { "apply_buff": "charge" } ] } },
          "buffs": { "charge": { "duration": 5.0 } },
          "procs": { "p": { "trigger": "on_cast", "chance": "0.5",
                            "effects": [ { "extend_buff": { "buff": "charge", "by": 1 } } ] } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "hit", "when": "buff_remaining.charge < 2" } ] }"#;
    let (plan, sp) = try_compile(read, rot).unwrap();
    let e = sim::run(&plan, &sp, &build(), &scenario(5.0), sim::Mode::Expected).unwrap_err();
    assert!(
        e.what.contains("is removed or extended by proc `p`"),
        "{}",
        e.what
    );
    sim::run(
        &plan,
        &sp,
        &build(),
        &scenario(5.0),
        sim::Mode::MonteCarlo {
            iterations: 2,
            seed: 1,
        },
    )
    .unwrap();
}

/// The effect round-trips as config and compares its extension bitwise.
#[test]
fn an_extend_buff_entry_parses_and_round_trips() {
    let e: EffectDef =
        serde_json::from_str(r#"{ "extend_buff": { "buff": "charge", "by": 0.3 } }"#).unwrap();
    assert_eq!(
        e,
        EffectDef::ExtendBuff(ExtendBuff {
            buff: "charge".into(),
            by: 0.3.into()
        })
    );
    let back: EffectDef = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
    assert_eq!(back, e);
}

/// `by` may be an expression, evaluated where the effect runs:
/// `lengthen` fires at 1, so `"0.25 + time"` adds 1.25 s — the literal
/// 1.25 pin exactly (800, uptime 3.75 / 8). Contrast `"0.25 + 2 *
/// time"`: 2.25 s, the charge runs 0 → 4.75 — strikes at 2, 3 and 4
/// doubled, 900, uptime 4.75 / 8.
#[test]
fn an_expression_extension_is_evaluated_where_the_effect_runs() {
    let (r, changes) = run(&def(r#""0.25 + time""#), ROT, 8.0);
    assert_eq!(r.total.total_damage, 800.0);
    assert!((r.buffs["charge"].uptime - 3.75 / 8.0).abs() < 1e-12);
    assert_eq!(changes[1], (BuffChange::Extended, 1));
    let (r, _) = run(&def(r#""0.25 + 2 * time""#), ROT, 8.0);
    assert_eq!(r.total.total_damage, 900.0);
    assert!((r.buffs["charge"].uptime - 4.75 / 8.0).abs() < 1e-12);
}

/// `by` reads the state as of the effect, not as of the cast's rule
/// check: `mark` also applies `other`; `lengthen` first removes it, then
/// extends by `1.25 * (1 - buff.other)` — 1.25 s, the literal pin (800).
/// Read stale, `buff.other` would still be 1: no extension, 700.
#[test]
fn an_expression_extension_reads_an_earlier_effects_state() {
    let simdef = def(r#""1.25 * (1 - buff.other)""#)
        .replace(
            r#""effects": [ { "apply_buff": "charge" } ]"#,
            r#""effects": [ { "apply_buff": "charge" }, { "apply_buff": "other" } ]"#,
        )
        .replace(
            r#""effects": [ { "extend_buff""#,
            r#""effects": [ { "remove_buff": "other" }, { "extend_buff""#,
        )
        .replace(
            r#""buffs": { "charge""#,
            r#""buffs": { "other": { "duration": 100 }, "charge""#,
        );
    for want in [
        r#"{ "apply_buff": "other" }"#,
        r#"{ "remove_buff": "other" }, { "extend_buff""#,
        r#""other": { "duration": 100 }"#,
    ] {
        assert!(simdef.contains(want), "{want}: {simdef}");
    }
    let (r, changes) = run(&simdef, ROT, 8.0);
    assert_eq!(r.total.total_damage, 800.0);
    assert!((r.buffs["charge"].uptime - 3.75 / 8.0).abs() < 1e-12);
    assert_eq!(changes[1], (BuffChange::Extended, 1));
}

/// An expression's value fails closed where it is evaluated: negative
/// at 1 (`time - 5` = -4) is a run error naming the effect's owner and
/// the instant; an `objective.<name>` read is a compile error (no
/// action world to read it in); an unknown symbol a compile error.
#[test]
fn an_expression_extension_fails_closed() {
    let (plan, sp) = try_compile(&def(r#""time - 5""#), ROT).unwrap();
    let e = sim::run(&plan, &sp, &build(), &scenario(8.0), sim::Mode::Expected).unwrap_err();
    assert!(
        e.what
            .contains("action `lengthen`: `extend_buff` of `charge` `by` at t=1: evaluated to -4"),
        "{}",
        e.what
    );
    let e = try_compile(&def(r#""objective.hit""#), ROT).unwrap_err();
    assert!(
        e.contains("an `objective.<name>` read is not allowed"),
        "{e}"
    );
    let e = try_compile(&def(r#""tiem""#), ROT).unwrap_err();
    assert!(e.contains("tiem"), "{e}");
}

/// An expression entry round-trips as config too, compared as text.
#[test]
fn an_expression_extend_buff_entry_round_trips() {
    let e: EffectDef =
        serde_json::from_str(r#"{ "extend_buff": { "buff": "charge", "by": "0.1 * time" } }"#)
            .unwrap();
    assert_eq!(
        e,
        EffectDef::ExtendBuff(ExtendBuff {
            buff: "charge".into(),
            by: "0.1 * time".into()
        })
    );
    let back: EffectDef = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
    assert_eq!(back, e);
}
