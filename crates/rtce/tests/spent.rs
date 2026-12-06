//! The sim word `spent.<resource>`: the amount of the resource the most
//! recently started rotation cast paid (0 where its cost names none of
//! it; 0 before the first cast). What a finisher that spends every combo
//! point reads for its damage, its buff's duration and its gains. Every
//! pin is hand-derived from the schedule in its comment, with a contrast.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};
use std::collections::BTreeMap;

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

/// What one run saw: each landing's `(time, action, damage)` and each
/// `env` application's expiry.
struct Seen {
    landings: Vec<(f64, String, f64)>,
    env_expiries: Vec<f64>,
}

/// `cp` (max 5, no regen, starts at 0). `build`: 1 s cast, +1 cp,
/// damage `build_dmg`. `fin`: instant, costs every cp, damage `fin_dmg`,
/// applies `env` for `spent.cp` seconds. The rotation casts `fin` once
/// `cp >= 2 + casts.fin`, else `build`, in a 10 s fight.
fn run(build_dmg: &str, fin_dmg: &str, mode: sim::Mode) -> Result<Seen, String> {
    let def = format!(
        r#"{{ "resources": {{ "cp": {{ "max": "5", "regen_per_sec": "0", "initial": "0" }} }},
          "actions": {{
            "build": {{ "cast_time": "1", "gain": {{ "cp": 1.0 }},
                        "damage": {{ "stats": {{ "dmg": "{build_dmg}" }} }} }},
            "fin": {{ "cast_time": "0", "cost": {{ "cp": "cp" }},
                      "damage": {{ "stats": {{ "dmg": "{fin_dmg}" }} }},
                      "effects": [ {{ "apply_buff": "env" }} ] }} }},
          "buffs": {{ "env": {{ "duration": "spent.cp" }} }},
          "damage_objective": "hit" }}"#
    );
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(&def).map_err(|e| e.to_string())?;
    let rotation: Rotation = serde_json::from_str(
        r#"{ "rules": [ { "action": "fin", "when": "cp >= 2 + casts.fin" },
                        { "action": "build" } ] }"#,
    )
    .unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 0.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10.0 } ] }"#).unwrap();
    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    let mut seen = Seen {
        landings: Vec::new(),
        env_expiries: Vec::new(),
    };
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                action, cast_id, ..
            } => {
                names.insert(cast_id, action.to_string());
            }
            SimEventKind::CastLanded {
                cast_id, damage, ..
            } => seen
                .landings
                .push((e.time, names[&cast_id].clone(), damage.unwrap_or(0.0))),
            SimEventKind::BuffChanged {
                buff: "env",
                next_expiry: Some(t),
                ..
            } => seen.env_expiries.push(t),
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(seen)
}

fn of(s: &Seen, action: &str) -> Vec<(f64, f64)> {
    s.landings
        .iter()
        .filter(|(_, a, _)| a == action)
        .map(|(t, _, d)| (*t, *d))
        .collect()
}

/// Builds land at 1 and 2 (cp 2): `fin` at 2 spends 2. Builds at 3, 4,
/// 5 (cp 3): `fin` at 5 spends 3. Builds at 6..9 (cp 4): `fin` at 9
/// spends 4. Damage `10 × spent.cp`: 20, 30, 40. `env` lasts the cp
/// spent: expiries 4, 8, 13. Contrast: a `fin` reading the pool itself
/// (`10 × cp`) reads it after the payment: 0 each time.
#[test]
fn a_finisher_reads_what_its_own_cast_spent() {
    let s = run("0", "10 * spent.cp", mc()).unwrap();
    assert_eq!(of(&s, "fin"), [(2.0, 20.0), (5.0, 30.0), (9.0, 40.0)]);
    assert_eq!(s.env_expiries, [4.0, 8.0, 13.0]);
    let s = run("0", "10 * cp", mc()).unwrap();
    assert_eq!(of(&s, "fin"), [(2.0, 0.0), (5.0, 0.0), (9.0, 0.0)]);
}

/// Every rotation cast stamps every resource: `build` pays no cp, so it
/// reads 0 even right after a `fin` (were only the named resources
/// stamped, the build starting at 2 would read 2). Before the first
/// cast it is 0 too. Builds land at 1..10 (the one started at 9 lands
/// at the horizon): 10, each dealing 1.
#[test]
fn a_cast_that_pays_none_reads_zero() {
    let s = run("1 + spent.cp", "0", mc()).unwrap();
    let builds = of(&s, "build");
    assert_eq!(builds.len(), 10, "{builds:?}");
    assert!(builds.iter().all(|&(_, d)| d == 1.0), "{builds:?}");
}

/// Expected mode stamps it the same way (the run is deterministic).
#[test]
fn expected_mode_stamps_it_too() {
    let s = run("0", "10 * spent.cp", sim::Mode::Expected).unwrap();
    assert_eq!(of(&s, "fin"), [(2.0, 20.0), (5.0, 30.0), (9.0, 40.0)]);
    assert_eq!(s.env_expiries, [4.0, 8.0, 13.0]);
}

/// An unknown resource is an unknown identifier.
#[test]
fn an_unknown_resource_fails_to_compile() {
    let e = run("0", "spent.nope", mc()).err().unwrap();
    assert!(e.contains("spent.nope"), "{e}");
}

fn mc() -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 1,
    }
}
