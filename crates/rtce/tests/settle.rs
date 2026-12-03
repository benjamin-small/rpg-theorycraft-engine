//! `SimDefaults::settle`: with it, the rotation decides once per
//! instant, after every event at that instant has resolved, instead of
//! after each one. Every pin is hand-derived from the schedule in its
//! comment, and each comes with a contrast run that changes only the
//! setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg`, `dmg = 100`.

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

/// The report and every cast start as `(time, action)`.
fn run_in(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    mode: sim::Mode,
) -> (sim::SimReport, Vec<(f64, String)>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let report = sim::run_with_events(&plan, &sp, &build, &scenario, mode, 0, |e: SimEvent<'_>| {
        if let SimEventKind::CastStarted { action, .. } = e.kind {
            starts.push((e.time, action.to_string()));
        }
    })
    .unwrap();
    (report, starts)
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

fn with_defaults(simdef: &str, defaults: &str) -> String {
    simdef.replacen("{", &format!(r#"{{ "defaults": {{ {defaults} }},"#), 1)
}

/// `go` (instant, once) applies `x` then `y`, both 2s, so at t=2 two
/// expiries coincide, `x`'s first (scheduled first). `probe` (instant,
/// once) wants `y` up and `x` gone: true only BETWEEN the two.
const TWO_EXPIRIES: &str = r#"{ "actions": {
        "go": { "cast_time": "0", "cooldown": 100,
                "effects": [ { "apply_buff": "x" }, { "apply_buff": "y" } ] },
        "probe": { "cast_time": "0", "cooldown": 100, "damage": {} } },
      "buffs": { "x": { "duration": 2 }, "y": { "duration": 2 } },
      "damage_objective": "hit" }"#;

const PROBE_RULES: &str = r#"{ "rules": [ { "action": "go" },
        { "action": "probe", "when": "buff.y * (1 - buff.x)" } ] }"#;

/// t0 go. t2: `x` expires, then `y`.
/// - absent: a decision after `x`'s expiry sees `y` up, `x` gone →
///   probe at 2 (100 damage).
/// - `settle: true`: the decision waits for `y`'s expiry too → no
///   probe, no damage.
#[test]
fn a_settled_instant_never_shows_the_rotation_half_its_events() {
    for mode in modes() {
        let (r, starts) = run_in(TWO_EXPIRIES, PROBE_RULES, 5.0, mode);
        assert_eq!(
            starts,
            [(0.0, "go".into()), (2.0, "probe".into())],
            "{mode:?}"
        );
        assert_eq!(r.total.total_damage, 100.0, "{mode:?}");

        let (s, settled) = run_in(
            &with_defaults(TWO_EXPIRIES, r#""settle": true"#),
            PROBE_RULES,
            5.0,
            mode,
        );
        assert_eq!(settled, [(0.0, "go".into())], "{mode:?}");
        assert_eq!(s.total.total_damage, 0.0, "{mode:?}");
    }
}

/// The decision still happens at a settled instant: `probe` now wants
/// both buffs GONE, which is true once the instant settles.
/// - absent and `settle: true` alike: probe at 2.
#[test]
fn the_settled_instant_still_decides() {
    let rules = r#"{ "rules": [ { "action": "go" },
        { "action": "probe", "when": "(1 - buff.y) * (1 - buff.x) * (time > 0)" } ] }"#;
    for mode in modes() {
        for def in [
            TWO_EXPIRIES.to_string(),
            with_defaults(TWO_EXPIRIES, r#""settle": true"#),
        ] {
            let (r, starts) = run_in(&def, rules, 5.0, mode);
            assert_eq!(
                starts,
                [(0.0, "go".into()), (2.0, "probe".into())],
                "{mode:?}"
            );
            assert_eq!(r.total.total_damage, 100.0, "{mode:?}");
        }
    }
}

/// `settle: false` is the default, spelled out.
#[test]
fn settle_false_is_the_default() {
    let (_, starts) = run_in(
        &with_defaults(TWO_EXPIRIES, r#""settle": false"#),
        PROBE_RULES,
        5.0,
        sim::Mode::Expected,
    );
    assert_eq!(starts, [(0.0, "go".into()), (2.0, "probe".into())]);
}
