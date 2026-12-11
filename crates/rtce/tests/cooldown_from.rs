//! `ActionDef::cooldown_from`: where an action's cooldown starts. The
//! default, `start`, arms it at cast start (as before); `landing` arms it
//! when the cast lands, so a cast time delays the next cast by that much
//! (SimulationCraft's Summon Demonic Tyrant and Call Dreadstalkers). Every
//! pin is hand-derived from the schedule in its comment, with a contrast
//! run that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg` with `dmg = 100`.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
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

fn modes() -> [sim::Mode; 2] {
    [
        sim::Mode::Expected,
        sim::Mode::MonteCarlo {
            iterations: 1,
            seed: 7,
        },
    ]
}

/// Every cast start as `(time, action, traced cooldown_ready_at)`.
type Starts = Vec<(f64, String, Option<f64>)>;

fn run(simdef: &str, rotation: &str, seconds: f64, mode: sim::Mode) -> Starts {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    sim::run_with_events(&plan, &sp, &build, &scenario, mode, 0, |e: SimEvent<'_>| {
        if let SimEventKind::CastStarted {
            action,
            cooldown_ready_at,
            ..
        } = e.kind
        {
            starts.push((e.time, action.to_string(), cooldown_ready_at));
        }
    })
    .unwrap();
    starts
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// `nuke`: a 2 s cast on a 10 s cooldown (from `from`, or the default
/// when `None`); `big`: a 1 s cast only while `cooldown.nuke > 9`;
/// `filler`: a 1 s cast. No GCD.
fn simdef(from: Option<&str>) -> String {
    let from = from.map_or(String::new(), |f| format!(r#""cooldown_from": "{f}","#));
    format!(
        r#"{{ "defaults": {{ "gcd": 0 }},
             "actions": {{
               "nuke": {{ "cast_time": "2", "cooldown": 10, {from} "damage": {{ "stats": {{}} }} }},
               "big": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }},
               "filler": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
             "damage_objective": "hit" }}"#
    )
}

const ROT: &str = r#"{ "rules": [ { "action": "nuke" },
                                  { "action": "big", "when": "cooldown.nuke > 9" },
                                  { "action": "filler" } ] }"#;

fn nukes(s: &Starts) -> Vec<f64> {
    s.iter().filter(|x| x.1 == "nuke").map(|x| x.0).collect()
}

// ------------------------------------------------------------------
// From the start (the default): nuke 0–2 (ready 10); at 2 the cooldown
// reads 8, so filler 2–3 … 9–10; nuke 10–12 (ready 20), 20–22.
// From the landing: nuke 0–2, ready 2 + 10 = 12; at 2 the cooldown reads
// the full 10 (> 9), so big 2–3; filler 3–4 … 11–12; nuke 12–14 (ready
// 24), big 14–15; nuke 24 — two nukes before 24, three by 25.
// ------------------------------------------------------------------
#[test]
fn a_cooldown_from_the_landing_starts_when_the_cast_lands() {
    for mode in modes() {
        let s = run(&simdef(None), ROT, 25.0, mode);
        let n = nukes(&s);
        assert_eq!(n.len(), 3, "{s:?}");
        assert!(close(n[1], 10.0) && close(n[2], 20.0), "{n:?}");
        assert!(!s.iter().any(|x| x.1 == "big"), "{s:?}");

        let s = run(&simdef(Some("landing")), ROT, 25.0, mode);
        let n = nukes(&s);
        assert_eq!(n.len(), 3, "{s:?}");
        assert!(close(n[1], 12.0) && close(n[2], 24.0), "{n:?}");
        let big: Vec<f64> = s.iter().filter(|x| x.1 == "big").map(|x| x.0).collect();
        assert!(
            big.len() == 2 && close(big[0], 2.0) && close(big[1], 14.0),
            "{big:?}"
        );
    }
}

/// `start` written out is the default.
#[test]
fn start_is_the_default() {
    for mode in modes() {
        assert_eq!(
            nukes(&run(&simdef(Some("start")), ROT, 25.0, mode)),
            nukes(&run(&simdef(None), ROT, 25.0, mode))
        );
    }
}

/// The trace's `cooldown_ready_at` at a landing-armed cast's start is
/// `None` (its cooldown is not armed yet); a start-armed cast's is its
/// ready instant.
#[test]
fn the_trace_shows_no_ready_instant_at_the_start() {
    let s = run(&simdef(Some("landing")), ROT, 3.0, sim::Mode::Expected);
    assert_eq!(s[0].1, "nuke");
    assert_eq!(s[0].2, None);
    let s = run(&simdef(None), ROT, 3.0, sim::Mode::Expected);
    assert_eq!(s[0].2, Some(10.0));
}

/// An instant cast lands at its start: the same schedule either way.
#[test]
fn an_instant_cast_arms_it_at_once() {
    let instant =
        |from: Option<&str>| simdef(from).replace(r#""cast_time": "2""#, r#""cast_time": "0""#);
    for mode in modes() {
        assert_eq!(
            nukes(&run(&instant(Some("landing")), ROT, 25.0, mode)),
            nukes(&run(&instant(None), ROT, 25.0, mode))
        );
    }
}

/// Fails closed: a segmented action (no single landing), an unknown value.
#[test]
fn it_fails_closed() {
    let seg = r#"{ "defaults": { "gcd": 0 },
                   "actions": { "chan": { "cooldown": 10, "cooldown_from": "landing",
                     "segments": [ { "duration": "1", "damage": { "stats": {} } } ] } },
                   "damage_objective": "hit" }"#;
    let e = try_compile(seg, r#"{ "rules": [ { "action": "chan" } ] }"#).unwrap_err();
    assert!(e.contains("chan") && e.contains("cooldown_from"), "{e}");
    let bad = simdef(Some("cast_end"));
    let e = try_compile(&bad, ROT).unwrap_err();
    assert!(e.contains("cast_end"), "{e}");
}
