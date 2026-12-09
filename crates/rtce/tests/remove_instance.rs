//! `EffectDef::RemoveInstance`: end ONE chosen instance of an
//! `add_independent` buff, picked by its rank in expiry order. Every pin
//! is hand-derived from the schedule in its comment.
//!
//! The fixture is the `remove_stack` one: a one-stat game, `hit = dmg ×
//! (1 + marked)` with `dmg = 100`.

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

/// The report and `charge`'s (time, change, stacks) records.
fn run(
    simdef: &str,
    rotation: &str,
    seconds: f64,
) -> (sim::SimReport, Vec<(f64, BuffChange, usize)>) {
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
                changes.push((e.time, change, stacks));
            }
        },
    )
    .unwrap();
    (report, changes)
}

/// `mark`, `cut` and `strike` share a 1 s GCD. `mark` casts at 0, 1, 2
/// and 3, each adding a 10 s `charge` of its own (expiring at 10, 11, 12
/// and 13); `cut` casts once, at 4, with `effect`; `strike` fills the
/// rest of a 20 s fight. Each charge instance pulses 3.5 s and 7 s after
/// it lands (its own clock).
fn def(effect: &str, on_reapply: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
            "mark": {{ "cast_time": "0", "effects": [ {{ "apply_buff": "charge" }} ] }},
            "cut": {{ "cast_time": "0", "effects": [ {effect} ] }},
            "strike": {{ "cast_time": "0", "damage": {{}} }},
            "pulse": {{ "cast_time": "0", "gcd": 0 }} }},
          "buffs": {{ "charge": {{ "duration": 10, "max_stacks": 5, "on_reapply": "{on_reapply}",
                                  "periodic": {{ "action": "pulse", "period": 3.5, "per_instance": true }} }} }},
          "damage_objective": "hit" }}"#
    )
}

const ROT: &str = r#"{ "rules": [ { "action": "mark", "when": "casts.mark < 4" },
                                  { "action": "cut", "when": "casts.cut < 1" },
                                  { "action": "strike" } ] }"#;

fn cut(rank: i64) -> String {
    def(
        &format!(r#"{{ "remove_instance": {{ "buff": "charge", "rank": {rank} }} }}"#),
        "add_independent",
    )
}

/// The times the charge's remaining instances expire.
fn expiries(changes: &[(f64, BuffChange, usize)]) -> Vec<f64> {
    changes
        .iter()
        .filter(|c| c.1 == BuffChange::Expired)
        .map(|c| c.0)
        .collect()
}

/// Rank 2 ends the instance that would expire second (the one from 1):
/// one record at 4 (3 stacks), then expiries at 10, 12 and 13. Its
/// clock stops with it: it never pulses (4.5, 8), so 6 pulses, not 8.
#[test]
fn a_positive_rank_counts_from_the_earliest_expiry() {
    let (r, changes) = run(&cut(2), ROT, 20.0);
    assert!(changes.contains(&(4.0, BuffChange::Removed, 3)));
    assert_eq!(expiries(&changes), [10.0, 12.0, 13.0]);
    assert_eq!(r.actions["pulse"].casts, 6);
}

/// Rank −1 ends the latest-expiring (the newest, from 3): expiries at
/// 10, 11 and 12. Rank −2 ends the one from 2: 10, 11 and 13.
#[test]
fn a_negative_rank_counts_from_the_latest_expiry() {
    let (_, changes) = run(&cut(-1), ROT, 20.0);
    assert!(changes.contains(&(4.0, BuffChange::Removed, 3)));
    assert_eq!(expiries(&changes), [10.0, 11.0, 12.0]);
    let (_, changes) = run(&cut(-2), ROT, 20.0);
    assert_eq!(expiries(&changes), [10.0, 11.0, 13.0]);
}

/// Rank 1 is exactly `remove_stack`: the same records and report.
#[test]
fn rank_one_is_remove_stack() {
    let (a, ca) = run(&cut(1), ROT, 20.0);
    let (b, cb) = run(
        &def(r#"{ "remove_stack": "charge" }"#, "add_independent"),
        ROT,
        20.0,
    );
    assert_eq!(ca, cb);
    assert_eq!(expiries(&ca), [11.0, 12.0, 13.0]);
    assert_eq!(a.actions["pulse"].casts, b.actions["pulse"].casts);
}

/// A rank past the live instances (5 or −5 of 4) is a no-op: no record,
/// all four expire on time and pulse twice each.
#[test]
fn a_rank_past_the_instances_is_a_no_op() {
    for rank in [5, -5] {
        let (r, changes) = run(&cut(rank), ROT, 20.0);
        assert!(!changes.iter().any(|c| c.1 == BuffChange::Removed));
        assert_eq!(expiries(&changes), [10.0, 11.0, 12.0, 13.0]);
        assert_eq!(r.actions["pulse"].casts, 8);
    }
}

/// On the only instance it ends the buff, as `remove_buff` does: `mark`
/// once at 0, `cut` (rank −1) at 1 — one Removed record to 0 stacks,
/// no expiry, uptime 1 / 20.
#[test]
fn the_last_instance_ends_the_buff() {
    let rot = r#"{ "rules": [ { "action": "mark", "when": "casts.mark < 1" },
                              { "action": "cut", "when": "casts.cut < 1" },
                              { "action": "strike" } ] }"#;
    let (r, changes) = run(&cut(-1), rot, 20.0);
    assert_eq!(
        changes,
        [(0.0, BuffChange::Applied, 1), (1.0, BuffChange::Removed, 0)]
    );
    assert!((r.buffs["charge"].uptime - 1.0 / 20.0).abs() < 1e-12);
}

#[test]
fn rank_zero_fails_closed() {
    let err = try_compile(&cut(0), ROT).unwrap_err();
    assert!(err.contains("action `cut`"), "{err}");
    assert!(err.contains("rank"), "{err}");
}

/// Only `add_independent` instances have an order of their own: under
/// a shared expiry or spent stacks "the second instance" means nothing.
#[test]
fn other_policies_fail_closed() {
    for policy in ["add_refresh_all", "add_async"] {
        let simdef = def(
            r#"{ "remove_instance": { "buff": "charge", "rank": 1 } }"#,
            policy,
        );
        let err = try_compile(&simdef, ROT).unwrap_err();
        assert!(err.contains("add_independent"), "{policy}: {err}");
    }
}

#[test]
fn an_unknown_buff_fails_closed() {
    let simdef = def(
        r#"{ "remove_instance": { "buff": "chrage", "rank": 1 } }"#,
        "add_independent",
    );
    let err = try_compile(&simdef, ROT).unwrap_err();
    assert!(err.contains("unknown buff `chrage`"), "{err}");
}

#[test]
fn a_proc_can_remove_an_instance() {
    // `strike` procs the cut (always, rank 2): the strike at 4 ends the
    // charge from 1, at 5 the one from 2, at 6 the one from 3; at 7 one
    // is left, so rank 2 is a no-op and the one from 0 runs on, to 10.
    let simdef = r#"{ "defaults": { "gcd": 1 }, "actions": {
            "mark": { "cast_time": "0", "effects": [ { "apply_buff": "charge" } ] },
            "strike": { "cast_time": "0", "damage": {} } },
          "buffs": { "charge": { "duration": 10, "max_stacks": 5, "on_reapply": "add_independent" } },
          "procs": { "cut": { "trigger": "on_cast", "actions": ["strike"], "chance": "1",
                              "effects": [ { "remove_instance": { "buff": "charge", "rank": 2 } } ] } },
          "damage_objective": "hit" }"#;
    let rot = r#"{ "rules": [ { "action": "mark", "when": "casts.mark < 4" },
                              { "action": "strike" } ] }"#;
    let (_, changes) = run(simdef, rot, 20.0);
    let removed: Vec<(f64, usize)> = changes
        .iter()
        .filter(|c| c.1 == BuffChange::Removed)
        .map(|c| (c.0, c.2))
        .collect();
    assert_eq!(removed, [(4.0, 3), (5.0, 2), (6.0, 1)]);
    assert_eq!(expiries(&changes), [10.0]);
}
