//! `EffectDef::RemoveStack`: one stack spent at a time. Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! `remove_buff` contrast run that changes only the effect under test.
//!
//! The fixture is a one-stat game, `hit = dmg × (1 + marked)` with
//! `dmg = 100`, where the `charge` buff drives `marked` while up: a cast
//! deals 100, or 200 when measured with a charge up.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, BuffChange, SimEvent, SimEventKind};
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

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
}

/// The EV report and `charge`'s stack count after each change.
fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Vec<usize>) {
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
                buff: "charge",
                stacks: n,
                change,
                ..
            } = e.kind
            {
                if change != BuffChange::ApplicationIgnored {
                    stacks.push(n);
                }
            }
        },
    )
    .unwrap();
    (report, stacks)
}

/// `gain` (instant, 1s GCD) adds a `charge` (10s, up to 3, refresh
/// all); `spend` (instant, 1s GCD) spends through `effect`. 6s fight:
/// gains at 0, 1, 2 (100, then 200, 200: measured before their own
/// application), spends at 3, 4, 5 (200 each, measured before the
/// spend) — 1100, stacks 1 2 3 2 1 0, the buff up 0→5. Contrast,
/// `remove_buff`: the spend at 3 ends all three, nothing casts after —
/// 700, stacks 1 2 3 0.
#[test]
fn a_stack_is_spent_one_at_a_time() {
    let def = |effect: &str| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
                "gain": {{ "cast_time": "0", "damage": {{}},
                          "effects": [ {{ "apply_buff": "charge" }} ] }},
                "spend": {{ "cast_time": "0", "damage": {{}},
                           "effects": [ {{ "{effect}": "charge" }} ] }} }},
              "buffs": {{ "charge": {{ "duration": 10.0, "max_stacks": 3,
                                     "on_reapply": "add_refresh_all",
                                     "conditions": {{ "marked": 1.0 }} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [
          { "action": "gain", "when": "casts.gain < 3" },
          { "action": "spend", "when": "stacks.charge > 0" } ] }"#;
    let (r, stacks) = run(&def("remove_stack"), rot, 6.0);
    assert_eq!(r.total.total_damage, 1100.0);
    assert_eq!(stacks, [1, 2, 3, 2, 1, 0]);
    assert_eq!(r.actions["spend"].casts, 3);
    assert!((r.buffs["charge"].uptime - 5.0 / 6.0).abs() < 1e-12);
    let (r, stacks) = run(&def("remove_buff"), rot, 6.0);
    assert_eq!(r.total.total_damage, 700.0);
    assert_eq!(stacks, [1, 2, 3, 0]);
}

/// Independent windows: gains at 0 and 1 (10s each, so 0→10 and
/// 1→11), a spend at 2 ends the one expiring first (0→10); the other
/// runs to 11, and the stale expiry at 10 ends nothing: 12s fight,
/// uptime 11/12. (Ending the newest would leave 0→10: 10/12.)
#[test]
fn an_independent_stack_spends_the_window_expiring_first() {
    let def = r#"{ "defaults": { "gcd": 1 }, "actions": {
            "gain": { "cast_time": "0", "effects": [ { "apply_buff": "charge" } ] },
            "spend": { "cast_time": "0", "effects": [ { "remove_stack": "charge" } ] } },
          "buffs": { "charge": { "duration": 10.0, "max_stacks": 3,
                                 "on_reapply": "add_independent" } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [
          { "action": "gain", "when": "casts.gain < 2" },
          { "action": "spend", "when": "casts.spend < 1" } ] }"#;
    let (r, stacks) = run(def, rot, 12.0);
    assert_eq!(stacks, [1, 2, 1, 0]);
    assert!(
        (r.buffs["charge"].uptime - 11.0 / 12.0).abs() < 1e-12,
        "{}",
        r.buffs["charge"].uptime
    );
}

/// The `remove_buff` guards cover it: an `ev_uptime: expected` buff
/// cannot lose a stack, and EV refuses a proc that spends a stack of a
/// buff the rotation reads.
#[test]
fn remove_stack_follows_the_remove_buff_guards() {
    let expected = r#"{ "actions": {
            "hit": { "cast_time": "1", "damage": {},
                     "effects": [ { "remove_stack": "charge" } ] } },
          "buffs": { "charge": { "duration": 5.0, "ev_uptime": "expected" } },
          "procs": { "p": { "trigger": "on_cast", "chance": "0.5", "apply_buff": "charge" } },
          "damage_objective": "hit" }"#;
    let e = try_compile(expected, r#"{ "rules": [ { "action": "hit" } ] }"#).unwrap_err();
    assert!(
        e.contains("`remove_buff`, `remove_stack` or `extend_buff` effect"),
        "{e}"
    );

    let read = r#"{ "actions": {
            "hit": { "cast_time": "1", "damage": {},
                     "effects": [ { "apply_buff": "charge" } ] } },
          "buffs": { "charge": { "duration": 5.0, "max_stacks": 2,
                                 "on_reapply": "add_refresh_all" } },
          "procs": { "p": { "trigger": "on_cast", "chance": "0.5",
                            "effects": [ { "remove_stack": "charge" } ] } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "hit", "when": "stacks.charge < 2" } ] }"#;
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
