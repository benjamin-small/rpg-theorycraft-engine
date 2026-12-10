//! The sim word `overflow.<resource>`: what the most recent gain into
//! the resource lost to its cap (`amount + gain - max`, at least 0),
//! stamped by every gain that names the resource (a rotation cast's or a
//! free cast's) and kept until the next one. What a combo point
//! generated over the cap reacts to (SimulationCraft's Coiled to Spring
//! and Overflowing Power). Every pin is hand-derived from the schedule
//! in its comment, with a contrast.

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

/// What one run saw: each landing's `(time, action, damage)` and the
/// times `coil` was applied.
struct Seen {
    landings: Vec<(f64, String, f64)>,
    coils: Vec<f64>,
}

/// `cp` (max 3, no regen, starts at 0) and `energy` (max 100). `build`:
/// 1 s cast, +2 cp, damage `build_dmg`. `tap`: 1 s cast, +1 energy
/// (no cp), damage `tap_dmg`. `extra` (free cast only): +1 cp, damage
/// `extra_dmg`. `procs` and `rules` are spliced in; the fight lasts
/// `secs`.
fn run(
    build_dmg: &str,
    tap_dmg: &str,
    extra_dmg: &str,
    procs: &str,
    rules: &str,
    secs: f64,
    mode: sim::Mode,
) -> Result<Seen, String> {
    let def = format!(
        r#"{{ "resources": {{
              "cp": {{ "max": "3", "regen_per_sec": "0", "initial": "0" }},
              "energy": {{ "max": "100", "regen_per_sec": "0", "initial": "0" }} }},
          "actions": {{
            "build": {{ "cast_time": "1", "gain": {{ "cp": 2.0 }},
                        "damage": {{ "stats": {{ "dmg": "{build_dmg}" }} }} }},
            "tap": {{ "cast_time": "1", "gain": {{ "energy": 1.0 }},
                      "damage": {{ "stats": {{ "dmg": "{tap_dmg}" }} }} }},
            "extra": {{ "cast_time": "0", "gain": {{ "cp": 1.0 }},
                        "damage": {{ "stats": {{ "dmg": "{extra_dmg}" }} }} }} }},
          "buffs": {{ "coil": {{ "duration": 100 }} }},
          "procs": {{ {procs} }},
          "damage_objective": "hit" }}"#
    );
    run_def(&game(), &def, r#"{ "dmg": 0.0 }"#, rules, secs, mode)
}

/// One run of `def` (a SimDef) under `game`, the build's stats being
/// `stats`, with `rules`, for `secs`.
fn run_def(
    game: &GameDef,
    def: &str,
    stats: &str,
    rules: &str,
    secs: f64,
    mode: sim::Mode,
) -> Result<Seen, String> {
    let plan = plan::compile(game).map_err(|e| e.to_string())?;
    let simdef: SimDef = serde_json::from_str(def).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(&format!(r#"{{ "rules": [ {rules} ] }}"#)).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(&format!(r#"{{ "stats": {stats} }}"#)).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {secs} }} ] }}"#
    ))
    .unwrap();
    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    let mut seen = Seen {
        landings: Vec::new(),
        coils: Vec::new(),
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
            SimEventKind::BuffChanged { buff: "coil", .. } => seen.coils.push(e.time),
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

const BUILD: &str = r#"{ "action": "build" }"#;

/// Builds land at 1..5, +2 cp each against a cap of 3: cp 0 → 2 (loses
/// 0), 2 → 3 (loses 1), then 3 → 3 (loses 2) three times. A build's
/// damage is measured after its gain: `10 × overflow.cp` = 0, 10, 20,
/// 20, 20. Contrast: `10 × cp` reads the capped pool, 20, 30, 30, 30, 30.
#[test]
fn a_gain_stamps_what_the_cap_cut_off() {
    let s = run("10 * overflow.cp", "0", "0", "", BUILD, 5.0, mc()).unwrap();
    let d: Vec<f64> = of(&s, "build").iter().map(|x| x.1).collect();
    assert_eq!(d, [0.0, 10.0, 20.0, 20.0, 20.0]);
    let s = run("10 * cp", "0", "0", "", BUILD, 5.0, mc()).unwrap();
    let d: Vec<f64> = of(&s, "build").iter().map(|x| x.1).collect();
    assert_eq!(d, [20.0, 30.0, 30.0, 30.0, 30.0]);
}

/// A gain naming another resource leaves it: builds at 1 and 2 (the
/// second loses 1), then `tap` (energy only) at 3 and 4 still reads
/// 1: `10 × overflow.cp` = 10, 10. Were every gain to zero every
/// resource, they would read 0. Before any gain it is 0: a fight of
/// taps only reads 0, 0.
#[test]
fn a_gain_into_another_resource_keeps_it() {
    let rules = r#"{ "action": "build", "when": "casts.build < 2" }, { "action": "tap" }"#;
    let s = run("0", "10 * overflow.cp", "0", "", rules, 4.0, mc()).unwrap();
    assert_eq!(of(&s, "tap"), [(3.0, 10.0), (4.0, 10.0)]);
    let s = run(
        "0",
        "10 * overflow.cp",
        "0",
        "",
        r#"{ "action": "tap" }"#,
        2.0,
        mc(),
    )
    .unwrap();
    assert_eq!(of(&s, "tap"), [(1.0, 0.0), (2.0, 0.0)]);
}

/// A free cast's gain stamps it too, and a later proc of the same
/// landing reads the latest gain. Each build's proc `a_extra` free-casts
/// `extra` (+1 cp); `b_coil` (rolled after it, procs roll in name order)
/// applies `coil` when `overflow.cp == 1`. At 1: build 0 → 2 (0), extra
/// 2 → 3 (0): no coil. At 2: build 3 → 3 (2), extra 3 → 3 (1): coil at
/// 2, not at 1. `extra`'s damage `100 × overflow.cp`: 0, 100. Contrast:
/// `b_coil` reading `overflow.cp == 2` (the build's own loss, were the
/// free cast not to stamp) never fires.
#[test]
fn a_free_cast_gain_stamps_it_and_later_procs_read_it() {
    let procs = |c: &str| {
        format!(
            r#""a_extra": {{ "trigger": "on_cast", "actions": ["build"], "chance": "1",
                             "cast_action": "extra" }},
               "b_coil": {{ "trigger": "on_cast", "actions": ["build"], "chance": "{c}",
                            "apply_buff": "coil" }}"#
        )
    };
    let s = run(
        "0",
        "0",
        "100 * overflow.cp",
        &procs("overflow.cp == 1"),
        BUILD,
        2.0,
        mc(),
    )
    .unwrap();
    assert_eq!(of(&s, "extra"), [(1.0, 0.0), (2.0, 100.0)]);
    assert_eq!(s.coils, [2.0]);
    let s = run("0", "0", "0", &procs("overflow.cp == 2"), BUILD, 2.0, mc()).unwrap();
    assert!(s.coils.is_empty(), "{:?}", s.coils);
}

/// Expected mode stamps it the same way (the run is deterministic).
#[test]
fn expected_mode_stamps_it_too() {
    let s = run(
        "10 * overflow.cp",
        "0",
        "0",
        "",
        BUILD,
        5.0,
        sim::Mode::Expected,
    )
    .unwrap();
    let d: Vec<f64> = of(&s, "build").iter().map(|x| x.1).collect();
    assert_eq!(d, [0.0, 10.0, 20.0, 20.0, 20.0]);
}

/// An unknown resource is an unknown identifier.
#[test]
fn an_unknown_resource_fails_to_compile() {
    let e = run("overflow.nope", "0", "0", "", BUILD, 1.0, mc())
        .err()
        .unwrap();
    assert!(e.contains("overflow.nope"), "{e}");
}

/// A gain counts only what IT lost: a cap lowered at the same instant
/// is not overflow. `cp`'s cap is `1 + 2 × buff.big`. `grow` (1 s)
/// applies `big` at 1 (cap 3); `pump` (+2) lands at 2 (0 → 2) and 3
/// (2 → 3); `drop` lands at 4, and its proc removes `big` (cap 1) and
/// then free-casts `extra` (+1). The pool already holds more than the
/// new cap, so `extra` lands at 1 and loses 1 of its 1: `100 ×
/// overflow.cp` = 100. Counting the cap's cut too would read 3: 300.
#[test]
fn a_lowered_cap_is_not_the_gain_s_overflow() {
    let def = r#"{ "resources": {
          "cp": { "max": "1 + 2 * buff.big", "regen_per_sec": "0", "initial": "0" } },
      "actions": {
        "grow": { "cast_time": "1", "damage": {}, "effects": [ { "apply_buff": "big" } ] },
        "pump": { "cast_time": "1", "gain": { "cp": 2.0 }, "damage": {} },
        "drop": { "cast_time": "1", "damage": {} },
        "extra": { "cast_time": "0", "gain": { "cp": 1.0 },
                   "damage": { "stats": { "dmg": "100 * overflow.cp" } } } },
      "buffs": { "big": { "duration": 100 } },
      "procs": { "p": { "trigger": "on_cast", "chance": "1", "actions": ["drop"],
                        "effects": [ { "remove_buff": "big" }, { "cast_action": "extra" } ] } },
      "damage_objective": "hit" }"#;
    let rules = r#"{ "action": "grow", "when": "casts.grow < 1" },
                   { "action": "pump", "when": "casts.pump < 2" }, { "action": "drop" }"#;
    let s = run_def(&game(), def, r#"{ "dmg": 0.0 }"#, rules, 4.0, mc()).unwrap();
    assert_eq!(of(&s, "extra"), [(4.0, 100.0)]);
}

/// A stat whose name starts `overflow.` but names no resource keeps its
/// declared value: `overflow.x` = 7 is read as 7.
#[test]
fn an_overflow_named_stat_without_such_a_resource_is_the_stat() {
    let game: GameDef = serde_json::from_str(
        r#"{ "stats": ["dmg", "overflow.x"], "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap();
    let def = r#"{ "actions": { "hit": { "cast_time": "1",
                     "damage": { "stats": { "dmg": "overflow.x" } } } },
                   "damage_objective": "hit" }"#;
    let s = run_def(
        &game,
        def,
        r#"{ "dmg": 0.0, "overflow.x": 7.0 }"#,
        r#"{ "action": "hit" }"#,
        1.0,
        mc(),
    )
    .unwrap();
    assert_eq!(of(&s, "hit"), [(1.0, 7.0)]);
}

fn mc() -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 1,
    }
}
