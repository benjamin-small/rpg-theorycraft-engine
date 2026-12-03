//! `Trigger::OnStart`: a proc that rolls when a rotation cast STARTS —
//! after the cast is committed (cost paid, cooldown and GCD armed),
//! before anything else of it — so what it applies is visible to that
//! same cast's own damage. Every pin is hand-derived from the schedule in
//! its comment, and each comes with a contrast run (the same proc as
//! `on_cast`) that changes only the setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg × (1 + marked)` with
//! `dmg = 100`, where the `marked` condition is driven by the `mark`
//! buff: a cast deals 100, or 200 when measured with the mark up.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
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

fn modes() -> [sim::Mode; 2] {
    [
        sim::Mode::Expected,
        sim::Mode::MonteCarlo {
            iterations: 1,
            seed: 7,
        },
    ]
}

/// `(time, name)` pairs, in order.
type Timeline = Vec<(f64, String)>;

/// The report, every cast start as `(time, action)`, and every proc
/// firing as `(time, proc)`.
fn run(
    simdef: &str,
    rotation: &str,
    seconds: f64,
    mode: sim::Mode,
) -> (sim::SimReport, Timeline, Timeline) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut starts = Vec::new();
    let mut fired = Vec::new();
    let report =
        sim::run_with_events(
            &plan,
            &sp,
            &build,
            &scenario,
            mode,
            0,
            |e: SimEvent<'_>| match e.kind {
                SimEventKind::CastStarted { action, .. } => {
                    starts.push((e.time, action.to_string()))
                }
                SimEventKind::ProcFired { proc, .. } => fired.push((e.time, proc.to_string())),
                _ => {}
            },
        )
        .unwrap();
    // The traced run and the plain one agree.
    let plain = sim::run(&plan, &sp, &build, &scenario, mode).unwrap();
    assert_eq!(plain.total.total_damage, report.total.total_damage);
    (report, starts, fired)
}

fn times(list: &[(f64, String)], name: &str) -> Vec<f64> {
    list.iter()
        .filter(|(_, n)| n == name)
        .map(|(t, _)| *t)
        .collect()
}

/// `zap` (instant, 100s cooldown, damaging) and the proc `fired_up`
/// (`trigger` as given, chance `chance`, zap only) marking for 10s.
fn zap(trigger: &str, chance: &str) -> String {
    format!(
        r#"{{ "actions": {{ "zap": {{ "cast_time": "0", "cooldown": 100, "damage": {{}} }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }} }},
          "procs": {{ "fired_up": {{ "trigger": "{trigger}", "chance": "{chance}",
                                   "actions": ["zap"],
                                   "effects": [ {{ "apply_buff": "mark" }} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

const ZAP: &str = r#"{ "rules": [ { "action": "zap" } ] }"#;

/// One zap at t0, 5s fight. `on_start`: the proc fires at 0 before the
/// landing is measured, so the zap lands marked — 200. Contrast,
/// `on_cast`: the proc fires at 0 AFTER the landing's damage — 100. Both
/// fire exactly once (EV weight 1 per cast, as `on_cast`).
#[test]
fn an_instant_cast_sees_its_own_start_proc() {
    for mode in modes() {
        let (r, starts, fired) = run(&zap("on_start", "1"), ZAP, 5.0, mode);
        assert_eq!(times(&starts, "zap"), [0.0], "{mode:?}");
        assert_eq!(times(&fired, "fired_up"), [0.0], "{mode:?}");
        assert_eq!(r.proc_counts["fired_up"], 1, "{mode:?}");
        assert_eq!(r.total.total_damage, 200.0, "{mode:?}");

        let (r, _, fired) = run(&zap("on_cast", "1"), ZAP, 5.0, mode);
        assert_eq!(times(&fired, "fired_up"), [0.0], "{mode:?}");
        assert_eq!(r.proc_counts["fired_up"], 1, "{mode:?}");
        assert_eq!(r.total.total_damage, 100.0, "{mode:?}");
    }
}

/// A damage-less action is cast-shaped too: `zap` without damage rolls
/// `on_start` (and fires) all the same.
#[test]
fn a_damageless_cast_rolls_on_start() {
    let def = zap("on_start", "1").replace(r#", "damage": {}"#, "");
    for mode in modes() {
        let (r, _, fired) = run(&def, ZAP, 5.0, mode);
        assert_eq!(times(&fired, "fired_up"), [0.0], "{mode:?}");
        assert_eq!(r.total.total_damage, 0.0, "{mode:?}");
    }
}

/// `bolt` (2s cast, 100s cooldown, damaging) with `fired_up` (`trigger`
/// as given, chance `chance`, bolt only) marking for 10s, and `probe`
/// (instant, off the GCD, 100s cooldown, damaging), `poll: 0.5`.
fn bolt(trigger: &str, chance: &str, measure: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "poll": 0.5 }},
          "actions": {{
            "bolt": {{ "cast_time": "2", "cooldown": 100, {measure} "damage": {{}} }},
            "probe": {{ "cast_time": "0", "gcd": 0, "cooldown": 100, "damage": {{}} }} }},
          "buffs": {{ "mark": {{ "duration": 10.0, "conditions": {{ "marked": 1.0 }} }} }},
          "procs": {{ "fired_up": {{ "trigger": "{trigger}", "chance": "{chance}",
                                   "actions": ["bolt"],
                                   "effects": [ {{ "apply_buff": "mark" }} ] }} }},
          "damage_objective": "hit" }}"#
    )
}

/// probe `while_casting` when the mark is up during bolt's cast.
const PROBE: &str = r#"{ "rules": [
      { "action": "probe", "while_casting": true, "when": "and(casting.bolt, buff.mark)" },
      { "action": "bolt" } ] }"#;

/// bolt 0→2, 5s fight. `on_start`: the mark is up from 0, inside the
/// cast, so the first poll (0.5) begins probe in-cast — measured marked,
/// 200 — and bolt lands marked, 200: 400. Contrast, `on_cast`: the mark
/// arrives at 2, as bolt ends, so `casting.bolt` is never true with it
/// up — no probe; bolt 100 (the mark lands after its damage).
#[test]
fn a_start_proc_is_up_during_its_cast() {
    for mode in modes() {
        let (r, starts, fired) = run(&bolt("on_start", "1", ""), PROBE, 5.0, mode);
        assert_eq!(times(&fired, "fired_up"), [0.0], "{mode:?}");
        assert_eq!(times(&starts, "probe"), [0.5], "{mode:?}");
        assert_eq!(r.actions["bolt"].damage, 200.0, "{mode:?}");
        assert_eq!(r.actions["probe"].damage, 200.0, "{mode:?}");

        let (r, starts, fired) = run(&bolt("on_cast", "1", ""), PROBE, 5.0, mode);
        assert_eq!(times(&fired, "fired_up"), [2.0], "{mode:?}");
        assert_eq!(times(&starts, "probe"), Vec::<f64>::new(), "{mode:?}");
        assert_eq!(r.total.total_damage, 100.0, "{mode:?}");
    }
}

/// Under `measure: "cast_start"` the snapshot is taken after the start
/// proc: bolt measured at 0 with the mark up — 200. Contrast, `on_cast`:
/// the snapshot at 0 predates the mark — 100.
#[test]
fn the_cast_start_snapshot_sees_the_start_proc() {
    let rot = r#"{ "rules": [ { "action": "bolt" } ] }"#;
    let m = r#""measure": "cast_start","#;
    for mode in modes() {
        let (r, _, _) = run(&bolt("on_start", "1", m), rot, 5.0, mode);
        assert_eq!(r.actions["bolt"].damage, 200.0, "{mode:?}");
        let (r, _, _) = run(&bolt("on_cast", "1", m), rot, 5.0, mode);
        assert_eq!(r.actions["bolt"].damage, 100.0, "{mode:?}");
    }
}

/// The chance is read at the START instant: `casts.bolt == 0` is true at
/// 0 (the cast counts at its landing) — fires, bolt 200. Contrast,
/// `on_cast`: read at the landing, where `casts.bolt` is 1 — never
/// fires, bolt 100.
#[test]
fn the_chance_is_read_at_the_start() {
    let rot = r#"{ "rules": [ { "action": "bolt" } ] }"#;
    for mode in modes() {
        let (r, _, fired) = run(&bolt("on_start", "casts.bolt == 0", ""), rot, 5.0, mode);
        assert_eq!(times(&fired, "fired_up"), [0.0], "{mode:?}");
        assert_eq!(r.actions["bolt"].damage, 200.0, "{mode:?}");
        let (r, _, fired) = run(&bolt("on_cast", "casts.bolt == 0", ""), rot, 5.0, mode);
        assert_eq!(fired, Vec::new(), "{mode:?}");
        assert_eq!(r.actions["bolt"].damage, 100.0, "{mode:?}");
    }
}

/// The ICD is read at the start too: zap without a cooldown, cast at 0,
/// 1, 2, … on a 1s GCD; `fired_up` with `icd: 2.5` fires at 0 and 3
/// (gated at 1 and 2) in a 4s fight. Every zap lands marked (200 × 4 at
/// 0, 1, 2, 3; the horizon cast at 4 never begins). Contrast, `on_cast`:
/// the same firing times, but zap 0 lands before its own mark — 700.
#[test]
fn the_icd_gates_start_rolls() {
    let def = |trigger: &str| {
        zap(trigger, "1")
            .replace(r#""cooldown": 100,"#, r#""gcd": 1,"#)
            .replace(
                r#""actions": ["zap"],"#,
                r#""actions": ["zap"], "icd": 2.5,"#,
            )
    };
    for mode in modes() {
        let (r, starts, fired) = run(&def("on_start"), ZAP, 4.0, mode);
        assert_eq!(times(&starts, "zap"), [0.0, 1.0, 2.0, 3.0], "{mode:?}");
        assert_eq!(times(&fired, "fired_up"), [0.0, 3.0], "{mode:?}");
        assert_eq!(r.total.total_damage, 800.0, "{mode:?}");
        let (r, _, fired) = run(&def("on_cast"), ZAP, 4.0, mode);
        assert_eq!(times(&fired, "fired_up"), [0.0, 3.0], "{mode:?}");
        assert_eq!(r.total.total_damage, 700.0, "{mode:?}");
    }
}

/// A free cast rolls no procs: bolt's `on_cast` proc free-casts `zap`,
/// whose `on_start` proc `echo` therefore never fires. Contrast: zap
/// cast by the rotation fires it.
#[test]
fn a_free_cast_rolls_no_start_proc() {
    let def = r#"{ "actions": {
            "bolt": { "cast_time": "1", "cooldown": 100, "damage": {} },
            "zap": { "cast_time": "0", "cooldown": 100, "damage": {} } },
          "buffs": { "mark": { "duration": 10.0, "conditions": { "marked": 1.0 } } },
          "procs": {
            "spark": { "trigger": "on_cast", "chance": "1", "actions": ["bolt"],
                       "effects": [ { "cast_action": "zap" } ] },
            "echo": { "trigger": "on_start", "chance": "1", "actions": ["zap"],
                      "effects": [ { "apply_buff": "mark" } ] } },
          "damage_objective": "hit" }"#;
    for mode in modes() {
        let (r, _, fired) = run(def, r#"{ "rules": [ { "action": "bolt" } ] }"#, 5.0, mode);
        assert_eq!(times(&fired, "echo"), Vec::<f64>::new(), "{mode:?}");
        assert_eq!(r.actions["zap"].casts, 1, "{mode:?}");
        let (_, _, fired) = run(def, ZAP, 5.0, mode);
        assert_eq!(times(&fired, "echo"), [0.0], "{mode:?}");
    }
}

/// `"on_start"` round-trips through serde.
#[test]
fn on_start_round_trips() {
    let t: rtce::simdef::Trigger = serde_json::from_str(r#""on_start""#).unwrap();
    assert_eq!(serde_json::to_string(&t).unwrap(), r#""on_start""#);
}
