//! `ActionDef::gain_random` and `ResourceDef::initial_random`: a uniform
//! draw added to a gain and to a pool's start, the two halves of a random
//! accumulator (SimulationCraft's Thriving Growth). The expected-value
//! pins are the draws' means, hand-added in each comment; the Monte Carlo
//! ones are the draws' ranges and means.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, Mode, ResourceChange, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

/// What one fight saw: `acc` and `loss` after their start and after each
/// gain, and the times the 50% proc `coin` fired.
#[derive(Debug, PartialEq)]
struct Seen {
    acc: Vec<f64>,
    loss: Vec<f64>,
    coins: Vec<f64>,
}

/// `tick` (1 s cast) back to back for `secs`, with `gain` spliced into
/// it; `res` is the rest of `acc`'s definition. `coin` rolls 50% a tick.
/// `loss` is a roomy second pool, for a gain that reads `overflow.acc`.
fn run(res: &str, gain: &str, secs: f64, mode: Mode, iteration: u32) -> Result<Seen, String> {
    let def = format!(
        r#"{{ "resources": {{ "acc": {{ "regen_per_sec": "0", {res} }},
              "loss": {{ "max": "1000", "regen_per_sec": "0", "initial": "0" }} }},
          "actions": {{
            "tick": {{ "cast_time": "1", {gain} "damage": {{}} }},
            "flip": {{ "cast_time": "0" }} }},
          "procs": {{ "coin": {{ "trigger": "on_hit", "actions": ["tick"], "chance": "0.5",
                                 "effects": [ {{ "cast_action": "flip" }} ] }} }},
          "damage_objective": "hit" }}"#
    );
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(&def).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "tick" } ] }"#).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 1.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {secs} }} ] }}"#
    ))
    .unwrap();
    let mut seen = Seen {
        acc: Vec::new(),
        loss: Vec::new(),
        coins: Vec::new(),
    };
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        mode,
        iteration,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::ResourceChanged {
                resource,
                change: ResourceChange::Initial | ResourceChange::Gain,
                amount,
                ..
            } => {
                if resource == "acc" {
                    seen.acc.push(amount)
                } else {
                    seen.loss.push(amount)
                }
            }
            SimEventKind::CastStarted { action: "flip", .. } => seen.coins.push(e.time),
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(seen)
}

const MC: Mode = Mode::MonteCarlo {
    iterations: 4,
    seed: 7,
};

const ROOMY: &str = r#""max": "1000000", "initial": "0""#;

/// Expected value credits the means: 10 + 50/2 = 35 at the start, then
/// 3 + 40/2 = 23 a tick. Contrast without the two fields: 10, +3.
#[test]
fn expected_value_credits_the_mean() {
    let res = r#""max": "1000", "initial": "10""#;
    let plain = run(res, r#""gain": { "acc": 3 },"#, 2.5, Mode::Expected, 0).unwrap();
    assert_eq!(plain.acc, [10.0, 13.0, 16.0]);
    let random = run(
        &format!(r#"{res}, "initial_random": "50""#),
        r#""gain": { "acc": 3 }, "gain_random": { "acc": 40 },"#,
        2.5,
        Mode::Expected,
        0,
    )
    .unwrap();
    assert_eq!(random.acc, [35.0, 58.0, 81.0]);
}

/// An expression is read at each cast complete: `10 * time` tops the
/// draws at 10, 20, 30, whose means are 5, 10, 15.
#[test]
fn the_top_is_read_at_cast_complete() {
    let seen = run(
        ROOMY,
        r#""gain_random": { "acc": "10 * time" },"#,
        3.5,
        Mode::Expected,
        0,
    )
    .unwrap();
    assert_eq!(seen.acc, [0.0, 5.0, 15.0, 30.0]);
}

/// Monte Carlo draws afresh for each cast: 4,000 draws from [0, 240) lie
/// in it, average 120 (standard error 240/sqrt(12)/sqrt(4000) = 1.10; the
/// pin is 4 of them) and fall a quarter in each quarter (standard error
/// 27; the pin is 5).
#[test]
fn monte_carlo_draws_each_gain_uniformly() {
    let seen = run(ROOMY, r#""gain_random": { "acc": 240 },"#, 4000.5, MC, 0).unwrap();
    let draws: Vec<f64> = seen.acc.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(draws.len(), 4000);
    assert!(draws.iter().all(|d| (0.0..240.0).contains(d)));
    let mean = draws.iter().sum::<f64>() / 4000.0;
    assert!((mean - 120.0).abs() < 4.4, "{mean}");
    for q in 0..4 {
        let lo = 60.0 * f64::from(q);
        let n = draws
            .iter()
            .filter(|d| (lo..lo + 60.0).contains(*d))
            .count();
        assert!((865..=1135).contains(&n), "quarter {q}: {n}");
    }
}

/// The start is drawn once an iteration, from [initial, initial + x):
/// 400 starts of 100 + [0, 800) average 500 (standard error 11.5; the
/// pin is 4).
#[test]
fn monte_carlo_draws_each_iterations_start() {
    let res = r#""max": "1000", "initial": "100", "initial_random": "800""#;
    let start = |seed, i| {
        let mode = Mode::MonteCarlo {
            iterations: 4,
            seed,
        };
        run(res, "", 1.5, mode, i).unwrap().acc[0]
    };
    let starts: Vec<f64> = (0..100)
        .flat_map(|seed| (0..4).map(move |i| start(seed, i)))
        .collect();
    assert!(starts.iter().all(|s| (100.0..900.0).contains(s)));
    let mean = starts.iter().sum::<f64>() / 400.0;
    assert!((mean - 500.0).abs() < 46.0, "{mean}");
    assert!(starts.iter().any(|s| *s < 200.0) && starts.iter().any(|s| *s > 800.0));
}

/// The draws have a stream of their own: the 50% proc fires at the same
/// instants with the two fields as without them.
#[test]
fn a_random_gain_moves_no_other_roll() {
    let plain = run(ROOMY, "", 40.5, MC, 3).unwrap();
    let random = run(
        &format!(r#"{ROOMY}, "initial_random": "50""#),
        r#""gain_random": { "acc": 240 },"#,
        40.5,
        MC,
        3,
    )
    .unwrap();
    assert!(plain.coins.len() > 10 && plain.coins.len() < 30);
    assert_eq!(random.coins, plain.coins);
}

/// `gain` and `gain_random` on one pool are ONE credit under one cap:
/// capped at 30 from 0, 5 + 40/2 = 25 fits, then 25 more is 30 with 20
/// lost, then 30 with 25 lost. Each tick's `loss` gain is read before its
/// credit, so it adds the previous tick's loss: 0, 0, 20.
#[test]
fn one_credit_one_cap_one_overflow() {
    let seen = run(
        r#""max": "30", "initial": "0""#,
        r#""gain": { "acc": 5, "loss": "overflow.acc" }, "gain_random": { "acc": 40 },"#,
        3.5,
        Mode::Expected,
        0,
    )
    .unwrap();
    assert_eq!(seen.acc, [0.0, 25.0, 30.0, 30.0]);
    assert_eq!(seen.loss, [0.0, 0.0, 0.0, 20.0]);
}

/// Every misuse fails closed, naming the field.
#[test]
fn misuse_fails_closed() {
    let err = |res: &str, gain: &str| run(res, gain, 1.5, Mode::Expected, 0).unwrap_err();
    let e = err(ROOMY, r#""gain_random": { "nope": 4 },"#);
    assert!(
        e.contains("unknown resource `nope` in gain_random"),
        "got: {e}"
    );
    let e = err(
        r#""max": "6", "units": { "concurrent": 3 }"#,
        r#""gain_random": { "acc": 4 },"#,
    );
    assert!(
        e.contains("action `tick` gain_random `acc`: a pool of discrete units"),
        "got: {e}"
    );
    for res in [
        r#""max": "6", "initial_random": "2""#,
        r#""max": "6", "initial": "0", "initial_random": "2", "units": { "concurrent": 3 }"#,
    ] {
        let e = err(res, "");
        assert!(
            e.contains("resource `acc` initial_random needs `initial`"),
            "got: {e}"
        );
    }
    let e = err(ROOMY, r#""gain_random": { "acc": "0 - 1" },"#);
    assert!(e.contains("gain_random"), "got: {e}");
    for x in ["0 - 1", "91"] {
        let e = err(
            &format!(r#""max": "100", "initial": "10", "initial_random": "{x}""#),
            "",
        );
        assert!(
            e.contains("resource `acc` initial_random evaluated to"),
            "got: {e}"
        );
    }
    // The boundary itself is legal: 10 + [0, 90) never passes 100.
    assert!(run(
        r#""max": "100", "initial": "10", "initial_random": "90""#,
        "",
        1.5,
        MC,
        0
    )
    .is_ok());
}
