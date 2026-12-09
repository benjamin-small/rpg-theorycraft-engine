//! Swings replaced by another attack: `SwingDef::replace`. At each
//! swing, with the replacement's `chance`, the swing free-casts the
//! replacement action instead of its own (SimulationCraft's Dual Threat:
//! 30% of a Windwalker's auto attacks become a kick). Every pin is
//! hand-derived from the schedule in its comment, and each comes with a
//! contrast run that changes only the setting under test.
//!
//! The fixture is a game with a crit event, `hit = dmg × (1 + scale) ×
//! crit factor 2` with `dmg = 100`: `melee` deals 100 (`scale` 0),
//! `kick` 300 (`scale` 2). Crit chance is 0 unless a test says so.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg", "scale", "crit_chance"], "conditions": [],
             "events": { "crit": { "chance": "crit_chance / 100", "factor": "2" } },
             "pipeline": [ { "name": "hit", "expr": "dmg * (1 + scale) * event_factors",
                             "branched": true } ],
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

fn build(crit: f64) -> BuildState {
    serde_json::from_str(&format!(
        r#"{{ "stats": {{ "dmg": 100.0, "scale": 0.0, "crit_chance": {crit} }} }}"#
    ))
    .unwrap()
}

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

/// A run's report and every cast start as `(time, action, triggered_by)`.
type Casts = Vec<(f64, String, Option<String>)>;

fn run_mode(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    mode: sim::Mode,
) -> Result<(sim::SimReport, Casts), String> {
    run_crit(simdef, rotation, seconds, mode, 0.0)
}

fn run_crit(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    mode: sim::Mode,
    crit: f64,
) -> Result<(sim::SimReport, Casts), String> {
    let (plan, sp) = try_compile(simdef, rotation)?;
    let mut casts = Vec::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build(crit),
        &scenario(seconds),
        mode,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted {
                action,
                triggered_by,
                ..
            } = e.kind
            {
                casts.push((e.time, action.to_string(), triggered_by.map(str::to_string)));
            }
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((report, casts))
}

fn mc(seed: u64) -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations: 1,
        seed,
    }
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> (sim::SimReport, Casts) {
    run_mode(simdef, rotation, seconds, mc(7)).unwrap()
}

fn times(casts: &Casts, action: &str) -> Vec<f64> {
    casts
        .iter()
        .filter(|(_, a, _)| a == action)
        .map(|(t, _, _)| *t)
        .collect()
}

const IDLE: &str = r#"{ "rules": [] }"#;

/// `melee` (100) on a 2 s swing from 0, `kick` (300), and `frenzy`
/// (a 0.5 s cast, 100 s cooldown) putting `frenzy` up 0.5 → 3. `extra`
/// is the swing's extra keys.
fn fight(extra: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "melee": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} }},
            "kick": {{ "cast_time": "0", "damage": {{ "stats": {{ "scale": 2.0 }} }} }},
            "frenzy": {{ "cast_time": "0.5", "cooldown": 100.0,
                         "effects": [ {{ "apply_buff": "frenzy" }} ] }} }},
          "buffs": {{ "frenzy": {{ "duration": 2.5 }} }},
          "swings": {{ "mh": {{ "action": "melee", "period": "2" {extra} }} }},
          "damage_objective": "hit" }}"#
    )
}

/// Chance 1: every swing (0, 2, 4 in a 5 s fight) is a kick, triggered
/// by the swing — 900. Contrast chance 0: three melee swings, 300.
#[test]
fn a_replaced_swing_casts_the_replacement_instead() {
    let (r, casts) = run(
        &fight(r#", "replace": { "action": "kick", "chance": "1" }"#),
        IDLE,
        5.0,
    );
    assert_eq!(times(&casts, "kick"), [0.0, 2.0, 4.0]);
    assert!(times(&casts, "melee").is_empty());
    assert!(casts.iter().all(|(_, _, by)| by.as_deref() == Some("mh")));
    assert_eq!(r.total.total_damage, 900.0);
    let (r, casts) = run(
        &fight(r#", "replace": { "action": "kick", "chance": "0" }"#),
        IDLE,
        5.0,
    );
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0]);
    assert!(times(&casts, "kick").is_empty());
    assert_eq!(r.total.total_damage, 300.0);
}

/// The chance is read at each swing's landing: `buff.frenzy` (up 0.5 →
/// 3) replaces only the swing at 2 — melee at 0 and 4, a kick at 2, 500.
/// Contrast no rotation (frenzy never up): 0, 2, 4 melee, 300.
#[test]
fn the_chance_is_read_at_the_swing() {
    let def = fight(r#", "replace": { "action": "kick", "chance": "buff.frenzy" }"#);
    let rot = r#"{ "rules": [ { "action": "frenzy" } ] }"#;
    let (r, casts) = run(&def, rot, 5.0);
    assert_eq!(times(&casts, "melee"), [0.0, 4.0]);
    assert_eq!(times(&casts, "kick"), [2.0]);
    assert_eq!(r.total.total_damage, 500.0);
    let (r, casts) = run(&def, IDLE, 5.0);
    assert_eq!(times(&casts, "melee"), [0.0, 2.0, 4.0]);
    assert_eq!(r.total.total_damage, 300.0);
}

/// Chance 0.3 over 1000 swings (a 2000 s fight, three seeds): every swing
/// is exactly one of the two, and the kicks are 30% ± 4.5% (over three
/// standard deviations) of them. The replacement is exclusive: melee +
/// kick casts = 1000 each run.
#[test]
fn a_partial_chance_replaces_that_share_exclusively() {
    let def = fight(r#", "replace": { "action": "kick", "chance": "0.3" }"#);
    for seed in [1, 2, 3] {
        let (_, casts) = run_mode(&def, IDLE, 1999.0, mc(seed)).unwrap();
        let kicks = times(&casts, "kick").len();
        let melees = times(&casts, "melee").len();
        assert_eq!(kicks + melees, 1000, "seed {seed}");
        assert!((255..=345).contains(&kicks), "seed {seed}: {kicks}");
    }
}

/// Monte Carlo only: Expected mode refuses a replaced swing, naming it.
#[test]
fn expected_mode_refuses() {
    let e = run_mode(
        &fight(r#", "replace": { "action": "kick", "chance": "0.3" }"#),
        IDLE,
        5.0,
        sim::Mode::Expected,
    )
    .err()
    .unwrap();
    assert!(
        e.contains("swing `mh` has `replace`, which Mode::Expected does not model"),
        "{e}"
    );
    // Without it Expected runs: 0, 2, 4 → 300.
    let (r, _) = run_mode(&fight(""), IDLE, 5.0, sim::Mode::Expected).unwrap();
    assert_eq!(r.total.total_damage, 300.0);
}

/// Fail closed, naming the swing: an unknown replacement (with a
/// did-you-mean), and a segmented one.
#[test]
fn bad_replacements_fail_to_compile() {
    let err = |def: &str| try_compile(def, IDLE).err().unwrap();
    let e = err(&fight(
        r#", "replace": { "action": "kik", "chance": "0.3" }"#,
    ));
    assert!(
        e.contains("swing `mh`: unknown action `kik`") && e.contains("did you mean `kick`"),
        "{e}"
    );
    let seg = fight(r#", "replace": { "action": "kick", "chance": "0.3" }"#).replace(
        r#""kick": { "cast_time": "0", "damage": { "stats": { "scale": 2.0 } } }"#,
        r#""kick": { "segments": [ { "duration": 1, "damage": {} } ] }"#,
    );
    let e = err(&seg);
    assert!(
        e.contains("swing `mh`: replacement `kick` is segmented"),
        "{e}"
    );
}

/// The roll has its own stream: with `melee` sampling its crits
/// (`free_cast_procs`, crit 50), a replacement that never wins (chance
/// 0) leaves the run's damage exactly as without one, on three seeds.
#[test]
fn the_roll_leaves_other_draws_alone() {
    let sampled = |extra: &str| {
        fight(extra).replace(
            r#""melee": { "cast_time": "0","#,
            r#""melee": { "cast_time": "0", "free_cast_procs": true,"#,
        )
    };
    for seed in [1, 3, 4] {
        let total = |extra: &str| {
            run_crit(&sampled(extra), IDLE, 199.0, mc(seed), 50.0)
                .unwrap()
                .0
                .total
                .total_damage
        };
        let plain = total("");
        assert_eq!(
            total(r#", "replace": { "action": "kick", "chance": "0" }"#),
            plain,
            "seed {seed}"
        );
        // 100 swings, each 100 or 200: not the expected 15000 exactly,
        // so the crits really are sampled.
        assert_ne!(plain, 15000.0, "seed {seed}");
    }
}

/// A swing a `skip` channel holds back rolls nothing: with chance 1,
/// `chan` (three 1 s segments from 0.5, `swing_hold: "skip"`) holds the
/// swing due at 2 to 4, so kicks land at 0, 4 and 6 only — 900 in a
/// 7 s fight. Contrast no hold: kicks at 0, 2, 4, 6, 1200.
#[test]
fn a_skipped_swing_rolls_no_replacement() {
    let def = |hold: &str| {
        fight(r#", "replace": { "action": "kick", "chance": "1" }"#).replacen(
            r#""frenzy": {"#,
            &format!(
                r#""wait": {{ "cast_time": "0.5", "cooldown": 100.0 }},
                   "chan": {{ "cooldown": 100.0{hold},
                              "segments": [ {{ "duration": 1 }}, {{ "duration": 1 }}, {{ "duration": 1 }} ] }},
                   "frenzy": {{"#
            ),
            1,
        )
    };
    let rot = r#"{ "rules": [ { "action": "wait" }, { "action": "chan" } ] }"#;
    let (r, casts) = run(&def(r#", "swing_hold": "skip""#), rot, 7.0);
    assert_eq!(times(&casts, "chan"), [0.5]);
    assert_eq!(times(&casts, "kick"), [0.0, 4.0, 6.0]);
    assert!(times(&casts, "melee").is_empty());
    assert_eq!(r.total.total_damage, 900.0);
    let (r, casts) = run(&def(""), rot, 7.0);
    assert_eq!(times(&casts, "kick"), [0.0, 2.0, 4.0, 6.0]);
    assert_eq!(r.total.total_damage, 1200.0);
}

/// A chance outside [0, 1] is a run error naming the swing and the
/// instant: `1.5 * buff.frenzy` (frenzy up 0.5 → 3) is 0 at the swing
/// at 0 and 1.5 at the swing at 2; `-buff.frenzy` is -1 there. Contrast
/// `buff.frenzy` (1 at 2): the run succeeds.
#[test]
fn a_chance_outside_zero_to_one_fails_the_run() {
    let rot = r#"{ "rules": [ { "action": "frenzy" } ] }"#;
    for (chance, value) in [("1.5 * buff.frenzy", "1.5"), ("-buff.frenzy", "-1")] {
        let def = fight(&format!(
            r#", "replace": {{ "action": "kick", "chance": "{chance}" }}"#
        ));
        let e = run_mode(&def, rot, 5.0, mc(7)).unwrap_err();
        assert!(e.contains("swing `mh`"), "{e}");
        assert!(e.contains(&format!("evaluated to {value} at t=2 ")), "{e}");
    }
    let def = fight(r#", "replace": { "action": "kick", "chance": "buff.frenzy" }"#);
    assert!(run_mode(&def, rot, 5.0, mc(7)).is_ok());
}
