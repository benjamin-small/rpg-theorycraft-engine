//! Swings held by the player's casts: `ActionDef::swing_hold`. A `push`
//! cast delays every pending swing by its cast time at its start; a
//! `skip` channel makes every swing that comes due while it is in flight
//! miss its landing, its clock restarting a full period from the due
//! time (SimulationCraft's Demon Hunter: The Hunt pushes the autos, a
//! swing due during Eye Beam is lost). Every pin is hand-derived from
//! the schedule in its comment, with a contrast run that changes only
//! the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg` with `dmg = 100`: each
//! landed swing deals 100, every other action nothing.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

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

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
}

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

/// A run's total damage and every `melee` cast start.
fn run_mode(simdef: &str, rotation: &str, seconds: f64, mode: sim::Mode) -> (f64, Vec<f64>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let mut swings = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        mode,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted { action, .. } = e.kind {
                if action == "melee" {
                    swings.push(e.time);
                }
            }
        },
    )
    .unwrap();
    (report.total.total_damage, swings)
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> (f64, Vec<f64>) {
    run_mode(
        simdef,
        rotation,
        seconds,
        sim::Mode::MonteCarlo {
            iterations: 1,
            seed: 7,
        },
    )
}

/// `melee` (100 a hit) swings every 2 s from `start`; `hunt` is a 1.5 s
/// cast and `beam` a three-segment, 3 s channel, both on a 100 s
/// cooldown. `hold` (`push`, `skip` or `""` for none) is `hunt`'s hold
/// when it is `push`, `beam`'s when it is `skip`.
fn fixture(start: f64, hold: &str) -> String {
    let field = |h: &str| {
        if hold == h {
            format!(r#", "swing_hold": "{h}""#)
        } else {
            String::new()
        }
    };
    let (hunt, beam) = (field("push"), field("skip"));
    format!(
        r#"{{ "actions": {{
            "melee": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "hunt": {{ "cast_time": "1.5", "cooldown": 100.0 {hunt} }},
            "beam": {{ "cooldown": 100.0 {beam},
                       "segments": [ {{ "duration": 1.0 }}, {{ "duration": 1.0 }},
                                     {{ "duration": 1.0 }} ] }} }},
          "swings": {{ "auto": {{ "action": "melee", "period": "2", "start": {start} }} }},
          "damage_objective": "hit" }}"#
    )
}

const HUNT: &str = r#"{ "rules": [ { "action": "hunt" } ] }"#;
const BEAM: &str = r#"{ "rules": [ { "action": "beam" } ] }"#;

/// `hunt` starts at 0 and pushes the swing due at 0.5 by its 1.5 s cast
/// to 2; the clock runs on from there: 2, 4, 6 in a 7 s fight — 300.
/// Unheld: 0.5, 2.5, 4.5, 6.5 — 400.
#[test]
fn a_push_cast_delays_the_pending_swing_by_its_cast_time() {
    let (dmg, swings) = run(&fixture(0.5, "push"), HUNT, 7.0);
    assert_eq!(swings, [2.0, 4.0, 6.0]);
    assert_eq!(dmg, 300.0);
    let (dmg, swings) = run(&fixture(0.5, ""), HUNT, 7.0);
    assert_eq!(swings, [0.5, 2.5, 4.5, 6.5]);
    assert_eq!(dmg, 400.0);
}

/// `beam` is in flight from 0 to 3: the swings due at 0.5 and 2.5 are
/// lost (each restarting the clock 2 s on), 4.5 and 6.5 land — 200.
/// Unheld: 0.5, 2.5, 4.5, 6.5 — 400.
#[test]
fn a_skip_channel_loses_the_swings_due_while_it_is_in_flight() {
    let (dmg, swings) = run(&fixture(0.5, "skip"), BEAM, 7.0);
    assert_eq!(swings, [4.5, 6.5]);
    assert_eq!(dmg, 200.0);
    let (dmg, swings) = run(&fixture(0.5, ""), BEAM, 7.0);
    assert_eq!(swings, [0.5, 2.5, 4.5, 6.5]);
    assert_eq!(dmg, 400.0);
}

/// Edges: a swing due at a non-last segment's landing (1) is lost, one
/// due at the channel's last landing (3) lands — 3 and 5 in a 6 s fight.
#[test]
fn a_skip_channel_ends_at_its_last_landing() {
    let (dmg, swings) = run(&fixture(1.0, "skip"), BEAM, 6.0);
    assert_eq!(swings, [3.0, 5.0]);
    assert_eq!(dmg, 200.0);
}

/// Expected mode holds the swings the same way (they are deterministic).
#[test]
fn both_holds_apply_in_expected_mode() {
    let (dmg, _) = run_mode(&fixture(0.5, "push"), HUNT, 7.0, sim::Mode::Expected);
    assert_eq!(dmg, 300.0);
    let (dmg, _) = run_mode(&fixture(0.5, "skip"), BEAM, 7.0, sim::Mode::Expected);
    assert_eq!(dmg, 200.0);
}

/// `push` needs a cast time to push by, `skip` a channel to skip in.
#[test]
fn a_hold_without_its_cast_shape_fails_closed() {
    let push_on_channel = r#"{ "actions": {
        "beam": { "swing_hold": "push", "segments": [ { "duration": 1.0 } ] } },
        "damage_objective": "hit" }"#;
    let e = try_compile(push_on_channel, BEAM).err().unwrap();
    assert!(
        e.contains("action `beam`: `swing_hold: push` needs a `cast_time`"),
        "{e}"
    );
    let skip_on_cast = r#"{ "actions": {
        "hunt": { "swing_hold": "skip", "cast_time": "1" } },
        "damage_objective": "hit" }"#;
    let e = try_compile(skip_on_cast, HUNT).err().unwrap();
    assert!(
        e.contains("action `hunt`: `swing_hold: skip` needs `segments`"),
        "{e}"
    );
    let e = try_compile(
        r#"{ "actions": { "hunt": { "swing_hold": "pause", "cast_time": "1" } },
             "damage_objective": "hit" }"#,
        HUNT,
    )
    .err()
    .unwrap();
    assert!(e.contains("unknown variant `pause`"), "{e}");
}

/// `fixture` plus a second swing, `pet` (also `melee`, 100 a hit, every
/// 2 s from 0.5), with `ignore_hold` set to `ignore`.
fn with_pet(hold: &str, ignore: bool) -> String {
    fixture(0.5, hold).replace(
        r#""swings": {"#,
        &format!(
            r#""swings": {{ "pet": {{ "action": "melee", "period": "2", "start": 0.5,
                              "ignore_hold": {ignore} }},"#
        ),
    )
}

/// A swing with `ignore_hold` lands through both holds (a hunter's pet
/// keeps biting through the hunter's channel): the pet's 0.5, 2.5, 4.5,
/// 6.5 all land beside the held swing — `push` 300 + 400, `skip` 200 +
/// 400. Without it the pet is held too: 300 + 300, 200 + 200.
#[test]
fn a_swing_that_ignores_holds_lands_through_them() {
    let (dmg, swings) = run(&with_pet("push", true), HUNT, 7.0);
    assert_eq!(swings, [0.5, 2.0, 2.5, 4.0, 4.5, 6.0, 6.5]);
    assert_eq!(dmg, 700.0);
    let (dmg, _) = run(&with_pet("push", false), HUNT, 7.0);
    assert_eq!(dmg, 600.0);
    let (dmg, swings) = run(&with_pet("skip", true), BEAM, 7.0);
    assert_eq!(swings, [0.5, 2.5, 4.5, 4.5, 6.5, 6.5]);
    assert_eq!(dmg, 600.0);
    let (dmg, _) = run(&with_pet("skip", false), BEAM, 7.0);
    assert_eq!(dmg, 400.0);
    let (dmg, _) = run_mode(&with_pet("skip", true), BEAM, 7.0, sim::Mode::Expected);
    assert_eq!(dmg, 600.0);
}
