//! `BuffDef::gather`: damage summed while a buff is up, dealt as one
//! payout when it ends (SimulationCraft's Execution Sentence). Every pin
//! is hand-derived from the schedule in its comment, with a contrast run
//! that changes only the gather.
//!
//! The fixture is a one-stat game, `hit = dmg × (1 + marked)` with
//! `dmg = 100`: a strike deals 100, and a DoT ticking `hit` deals 100 a
//! second.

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

fn scenario(seconds: f64) -> Scenario {
    serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap()
}

fn build() -> BuildState {
    serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
}

fn run(simdef: &str, rotation: &str, seconds: f64) -> sim::SimReport {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    sim::run(
        &plan,
        &sp,
        &build(),
        &scenario(seconds),
        sim::Mode::Expected,
    )
    .unwrap()
}

/// `sentence` (1 s GCD, once) deals 100 and applies `es` (3.5 s);
/// `strike` then casts at 1..7 (100 each), and `melee` swings every 1 s
/// from 0.5 (100 each). In an 8 s fight: sentence 100, strikes 700,
/// swings at 0.5..7.5 800. `es` is up 0 → 3.5 and gathers the strikes at
/// 1, 2, 3 and the swings at 0.5, 1.5, 2.5 — not the sentence's own hit,
/// measured before its effects: 600 × 0.2 = 120. With `melee` excluded,
/// 300 × 0.2 = 60; at fraction 0, nothing.
fn def(gather: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
            "sentence": {{ "cast_time": "0", "cooldown": 100, "damage": {{}},
                          "effects": [ {{ "apply_buff": "es" }} ] }},
            "strike": {{ "cast_time": "0", "damage": {{}} }},
            "melee": {{ "cast_time": "0", "gcd": 0, "damage": {{}} }} }},
          "swings": {{ "mh": {{ "action": "melee", "period": 1, "start": 0.5 }} }},
          "buffs": {{ "es": {{ "duration": 3.5, "gather": {gather} }} }},
          "damage_objective": "hit" }}"#
    )
}

const ROT: &str = r#"{ "rules": [ { "action": "sentence" }, { "action": "strike" } ] }"#;

#[test]
fn a_gather_pays_its_share_when_it_ends() {
    let r = run(&def(r#"{ "fraction": 0.2 }"#), ROT, 8.0);
    assert_eq!(r.actions["strike"].casts, 7);
    assert_eq!(r.buffs["es"].damage, 120.0);
    assert_eq!(r.total.total_damage, 1600.0 + 120.0);

    let r = run(
        &def(r#"{ "fraction": 0.2, "exclude": ["melee"] }"#),
        ROT,
        8.0,
    );
    assert_eq!(r.buffs["es"].damage, 60.0);
    assert_eq!(r.total.total_damage, 1660.0);

    let r = run(&def(r#"{ "fraction": 0 }"#), ROT, 8.0);
    assert_eq!(r.buffs["es"].damage, 0.0);
    assert_eq!(r.total.total_damage, 1600.0);

    // Monte Carlo, nothing random: the same.
    let (plan, sp) = try_compile(&def(r#"{ "fraction": 0.2 }"#), ROT).unwrap();
    let mc = sim::run(
        &plan,
        &sp,
        &build(),
        &scenario(8.0),
        sim::Mode::MonteCarlo {
            iterations: 2,
            seed: 3,
        },
    )
    .unwrap();
    assert_eq!(mc.total.total_damage, 1720.0);
}

/// The payout is one `BuffDamage` at the expiry instant, 3.5.
#[test]
fn the_payout_is_one_event_at_the_end() {
    let (plan, sp) = try_compile(&def(r#"{ "fraction": 0.2 }"#), ROT).unwrap();
    let mut paid = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(8.0),
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::BuffDamage {
                buff: "es", damage, ..
            } = e.kind
            {
                paid.push((e.time, damage));
            }
        },
    )
    .unwrap();
    assert_eq!(paid, [(3.5, 120.0)]);
}

/// Ticks count as they accrue: `sentence` applies a `burn` DoT (100/s,
/// 10 s) and `es` (3.5 s); `es` gathers 350 of tick damage: 70. The
/// 8 s fight: burn 800 + 70. Contrast, `burn` excluded: 0.
#[test]
fn ticks_are_gathered_while_the_buff_is_up() {
    let def = |exclude: &str| {
        format!(
            r#"{{ "actions": {{
                "sentence": {{ "cast_time": "0", "cooldown": 100,
                    "effects": [ {{ "apply_buff": "burn" }}, {{ "apply_buff": "es" }} ] }} }},
              "buffs": {{ "burn": {{ "duration": 10, "tick_objective": {{ "objective": "hit",
                                                                     "snapshot": false }} }},
                         "es": {{ "duration": 3.5,
                                 "gather": {{ "fraction": 0.2, "exclude": [{exclude}] }} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "sentence" } ] }"#;
    let r = run(&def(""), rot, 8.0);
    assert!(
        (r.buffs["es"].damage - 70.0).abs() < 1e-9,
        "{}",
        r.buffs["es"].damage
    );
    assert!((r.total.total_damage - 870.0).abs() < 1e-9);
    let r = run(&def(r#""burn""#), rot, 8.0);
    assert_eq!(r.buffs["es"].damage, 0.0);
}

/// A removal ends the window and pays then: `detonate` once two strikes
/// have landed (sentence 0, strikes 1 and 2, detonate 3, strikes 4..7):
/// 200 × 0.2 = 40, total 100 + 600 + 40 (no swings here). A gather
/// still up at the horizon (100 s) pays nothing: 700.
#[test]
fn a_removal_pays_at_once_and_the_horizon_pays_nothing() {
    let def = |dur: f64| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
                "sentence": {{ "cast_time": "0", "cooldown": 100, "damage": {{}},
                              "effects": [ {{ "apply_buff": "es" }} ] }},
                "detonate": {{ "cast_time": "0", "cooldown": 100,
                              "effects": [ {{ "remove_buff": "es" }} ] }},
                "strike": {{ "cast_time": "0", "damage": {{}} }} }},
              "buffs": {{ "es": {{ "duration": {dur}, "gather": {{ "fraction": 0.2 }} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "sentence" },
                              { "action": "detonate", "when": "casts.strike >= 2" },
                              { "action": "strike" } ] }"#;
    let r = run(&def(100.0), rot, 8.0);
    assert_eq!(r.buffs["es"].damage, 40.0);
    assert_eq!(r.total.total_damage, 740.0);
    let rot = r#"{ "rules": [ { "action": "sentence" }, { "action": "strike" } ] }"#;
    let r = run(&def(100.0), rot, 8.0);
    assert_eq!(r.buffs["es"].damage, 0.0);
    assert_eq!(r.total.total_damage, 800.0);
}

/// A second window starts from an empty sum: `es` (1.5 s) applied at 0
/// and at 4 (cooldown 4) gathers strikes at 1 (100) and at 5 (100):
/// two payouts of 20, not 20 then 40. 8 s: sentence ×2 200, strikes at
/// 1, 2, 3, 5, 6, 7 600, payouts 40.
#[test]
fn each_window_gathers_from_zero() {
    let def = r#"{ "defaults": { "gcd": 1 }, "actions": {
            "sentence": { "cast_time": "0", "cooldown": 4, "damage": {},
                          "effects": [ { "apply_buff": "es" } ] },
            "strike": { "cast_time": "0", "damage": {} } },
          "buffs": { "es": { "duration": 1.5, "gather": { "fraction": 0.2 } } },
          "damage_objective": "hit" }"#;
    let r = run(def, ROT, 8.0);
    assert_eq!(r.actions["sentence"].casts, 2);
    assert_eq!(r.buffs["es"].damage, 40.0);
    assert_eq!(r.total.total_damage, 840.0);
}

/// Fail closed, naming the buff.
#[test]
fn gather_fails_closed() {
    let with = |buff: &str| {
        format!(
            r#"{{ "actions": {{ "hit": {{ "cast_time": "1", "damage": {{}},
                     "effects": [ {{ "apply_buff": "es" }} ] }} }},
              "buffs": {{ "es": {buff} }}, "damage_objective": "hit" }}"#
        )
    };
    let rot = r#"{ "rules": [ { "action": "hit" } ] }"#;
    let cases = [
        (
            r#"{ "duration": 5, "gather": { "fraction": -0.1 } }"#,
            "buff `es` gather: fraction must be finite and >= 0, got -0.1",
        ),
        (
            r#"{ "duration": 5, "max_stacks": 2, "on_reapply": "add_refresh_all",
                 "gather": { "fraction": 0.2 } }"#,
            "buff `es` gather: a gather is one window with one sum",
        ),
        (
            r#"{ "duration": 5, "tick_objective": { "objective": "hit", "snapshot": false },
                 "gather": { "fraction": 0.2 } }"#,
            "buff `es` gather: a gather pays out its own lump",
        ),
        (
            r#"{ "duration": 5, "ev_uptime": "expected", "gather": { "fraction": 0.2 } }"#,
            "buff `es` gather: a gather needs a discrete window",
        ),
        (
            r#"{ "duration": 5, "gather": { "fraction": 0.2, "exclude": ["meele"] } }"#,
            "buff `es` gather: exclude names `meele`, which is neither an action nor a buff",
        ),
        (
            r#"{ "duration": 5, "gather": { "fraction": 0.2, "exlude": [] } }"#,
            "buff `es` gather",
        ),
    ];
    for (buff, want) in cases {
        let e = try_compile(&with(buff), rot).unwrap_err();
        assert!(e.contains(want), "{e}\n  wanted: {want}");
    }
}

/// `each: true` pays every credit at once instead of one lump at the
/// end (SimulationCraft's residual actions: Shadow Blades' and Goremaw's
/// Bite's echoes). The `def` schedule: `es` (0 → 3.5) credits the swings
/// at 0.5, 1.5, 2.5 and the strikes at 1, 2, 3, each 100: six payouts of
/// 20 at those instants, 120 in all, the lump's total. Contrast, a
/// window still up at the horizon (100 s): the lump pays nothing, `each`
/// pays all seven strikes and eight swings, 15 × 20 = 300.
#[test]
fn each_pays_every_credit_at_once() {
    let r = run(&def(r#"{ "fraction": 0.2, "each": true }"#), ROT, 8.0);
    assert_eq!(r.buffs["es"].damage, 120.0);
    assert_eq!(r.total.total_damage, 1720.0);
    // The one phase carries the echoes too.
    assert_eq!(r.phases[0].total_damage, 1720.0);

    let (plan, sp) = try_compile(&def(r#"{ "fraction": 0.2, "each": true }"#), ROT).unwrap();
    let mut paid = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build(),
        &scenario(8.0),
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| {
            if let SimEventKind::BuffDamage {
                buff: "es", damage, ..
            } = e.kind
            {
                paid.push((e.time, damage));
            }
        },
    )
    .unwrap();
    assert_eq!(
        paid,
        [
            (0.5, 20.0),
            (1.0, 20.0),
            (1.5, 20.0),
            (2.0, 20.0),
            (2.5, 20.0),
            (3.0, 20.0)
        ]
    );

    let long = def(r#"{ "fraction": 0.2, "each": true }"#).replace("3.5", "100");
    let r = run(&long, ROT, 8.0);
    assert_eq!(r.buffs["es"].damage, 300.0);
    let long = def(r#"{ "fraction": 0.2 }"#).replace("3.5", "100");
    let r = run(&long, ROT, 8.0);
    assert_eq!(r.buffs["es"].damage, 0.0);
}

/// An `each` payout is an echo, not a credit: no gather sums it, so two
/// echoes never feed each other. `es` (each, 0.2) and `lump` (0.5) are
/// both up 0 → 3.5 over the same 600 of credits: es pays 120 and lump
/// 300, not 0.5 × (600 + 120) = 360. Two `each` gathers echo the 600
/// once apiece (120 + 60), not without end.
#[test]
fn an_echo_is_never_gathered() {
    let two = |a: &str, b: &str| {
        format!(
            r#"{{ "defaults": {{ "gcd": 1 }}, "actions": {{
                "sentence": {{ "cast_time": "0", "cooldown": 100, "damage": {{}},
                              "effects": [ {{ "apply_buff": "es" }}, {{ "apply_buff": "lump" }} ] }},
                "strike": {{ "cast_time": "0", "damage": {{}} }},
                "melee": {{ "cast_time": "0", "gcd": 0, "damage": {{}} }} }},
              "swings": {{ "mh": {{ "action": "melee", "period": 1, "start": 0.5 }} }},
              "buffs": {{ "es": {{ "duration": 3.5, "gather": {a} }},
                         "lump": {{ "duration": 3.5, "gather": {b} }} }},
              "damage_objective": "hit" }}"#
        )
    };
    let r = run(
        &two(
            r#"{ "fraction": 0.2, "each": true }"#,
            r#"{ "fraction": 0.5 }"#,
        ),
        ROT,
        8.0,
    );
    assert_eq!(r.buffs["es"].damage, 120.0);
    assert_eq!(r.buffs["lump"].damage, 300.0);
    let r = run(
        &two(
            r#"{ "fraction": 0.2, "each": true }"#,
            r#"{ "fraction": 0.1, "each": true }"#,
        ),
        ROT,
        8.0,
    );
    assert_eq!(r.buffs["es"].damage, 120.0);
    assert!((r.buffs["lump"].damage - 60.0).abs() < 1e-9);
    assert!((r.total.total_damage - 1780.0).abs() < 1e-9);
}

/// `expiry_discards`: `es` running out at 3.5 pays nothing, removed at 3
/// it pays what it gathered; the next window starts from zero. Without
/// the field both ends pay.
#[test]
fn expiry_discards_pays_only_an_explicit_end() {
    // The strikes at 1, 2, 3 are in the sum when it runs out at 3.5: 60.
    for (field, want) in [(r#", "expiry_discards": true"#, 0.0), ("", 60.0)] {
        let g = format!(r#"{{ "fraction": 0.2, "exclude": ["melee"]{field} }}"#);
        let r = run(&def(&g), ROT, 8.0);
        assert_eq!(r.buffs["es"].damage, want, "{field}");
        assert_eq!(r.total.total_damage, 1600.0 + want, "{field}");
    }
    // A second sentence at 4: the first window (strikes 1, 2, 3) lapsed at
    // 3.5; the second gathers the strikes at 5 and 6 and `end` removes it
    // at 7, before that cast deals its damage: 200 x 0.2 = 40, not 100.
    let d = def(r#"{ "fraction": 0.2, "exclude": ["melee"], "expiry_discards": true }"#)
        .replace(r#""cooldown": 100"#, r#""cooldown": 4"#)
        .replace(
            r#""strike": {"#,
            r#""end": { "cast_time": "0", "effects": [ { "remove_buff": "es" } ] },
               "strike": {"#,
        );
    let rot = r#"{ "rules": [ { "action": "end", "when": "time == 7" },
                              { "action": "sentence" }, { "action": "strike" } ] }"#;
    assert_eq!(run(&d, rot, 7.5).buffs["es"].damage, 40.0);
}

#[test]
fn expiry_discards_with_each_fails_closed() {
    let g = r#"{ "fraction": 0.2, "each": true, "expiry_discards": true }"#;
    let e = try_compile(&def(g), ROT).unwrap_err();
    assert!(e.contains("`es`") && e.contains("expiry_discards"), "{e}");
}
