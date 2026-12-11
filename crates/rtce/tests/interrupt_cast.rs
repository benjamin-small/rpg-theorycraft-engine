//! `EffectDef::InterruptCast`: an effect stops the actor's in-flight
//! cast, as SimulationCraft's Void Metamorphosis ending interrupts the
//! Predator's Wake being cast in it. Every pin is hand-derived from the
//! schedule in its comment, with a contrast run that changes only the
//! setting under test.
//!
//! The fixture: one stat (`dmg` = 100), a 1 s GCD, `mana` (100, no
//! regen). `go` (instant, cooldown 100) applies `form` for `form_for`
//! seconds; `form` free-casts `stop` when it expires, and `stop`'s
//! effects are the test's. `bolt` (1 s cast) costs 10 mana and deals
//! 100; `ray` is a 3 × 1 s channel, 100 a segment.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, ResourceChange, SimEvent, SimEventKind, SimReport};
use rtce::simdef::{EffectDef, InterruptCast, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"],
             "pipeline": [ { "name": "hit", "expr": "dmg" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

const STOP: &str = r#"{ "interrupt_cast": {} }"#;
const REFUND: &str = r#"{ "interrupt_cast": { "refund": true } }"#;

fn def(form_for: f64, stop: &str, bolt_extra: &str, defaults: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 {defaults} }},
          "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
          "actions": {{
            "go": {{ "cast_time": "0", "cooldown": 100, "apply_buff": ["form"] }},
            "stop": {{ "cast_time": "0", "effects": [ {stop} ] }},
            "bolt": {{ "cast_time": "1", "cost": {{ "mana": 10 }}, "damage": {{}} {bolt_extra} }},
            "ray": {{ "segments": [ {{ "duration": 1, "damage": {{}} }},
                                    {{ "duration": 1, "damage": {{}} }},
                                    {{ "duration": 1, "damage": {{}} }} ] }} }},
          "buffs": {{ "form": {{ "duration": {form_for}, "expire_action": "stop" }} }},
          "damage_objective": "hit" }}"#
    )
}

/// What a run saw: (time, action) of every damaging landing, (time,
/// segments landed, replacement) of every cancel, the action each
/// cancel names, mana's (time, change,
/// amount) records, and the report.
struct Seen {
    lands: Vec<(f64, String)>,
    cancels: Vec<(f64, u32, String)>,
    cancelled: Vec<String>,
    mana: Vec<(f64, ResourceChange, f64)>,
    report: SimReport,
}

fn try_run(def: &str, rules: &str, seconds: f64) -> Result<Seen, String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(def).map_err(|e| e.to_string())?;
    let rotation = serde_json::from_str(&format!(r#"{{ "rules": [ {rules} ] }}"#)).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut lands = Vec::new();
    let mut cancels = Vec::new();
    let mut cancelled = Vec::new();
    let mut mana = Vec::new();
    let mut names = std::collections::HashMap::new();
    let report = sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        sim::Mode::Expected,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted {
                cast_id, action, ..
            } => {
                names.insert(cast_id, action.to_string());
            }
            SimEventKind::CastLanded {
                cast_id,
                damage: Some(_),
                ..
            } => lands.push((e.time, names[&cast_id].clone())),
            SimEventKind::CastCancelled {
                cast_id,
                segments_landed,
                replacement,
            } => {
                cancels.push((e.time, segments_landed, replacement.to_string()));
                cancelled.push(names[&cast_id].clone());
            }
            SimEventKind::ResourceChanged {
                resource: "mana",
                change,
                amount,
                ..
            } => mana.push((e.time, change, amount)),
            _ => {}
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(Seen {
        lands,
        cancels,
        cancelled,
        mana,
        report,
    })
}

fn run(def: &str, rules: &str, seconds: f64) -> Seen {
    try_run(def, rules, seconds).unwrap()
}

const BOLTS: &str = r#"{ "action": "go" }, { "action": "bolt" }"#;
const RAYS: &str = r#"{ "action": "go" }, { "action": "ray" }"#;

fn at(lands: &[(f64, String)]) -> Vec<f64> {
    lands.iter().map(|(t, _)| *t).collect()
}

/// `go` at 0; `bolt` begins at 1 (the GCD), due at 2. `form` ends at
/// 1.5 and interrupts it: no landing at 2, one cancel with no
/// replacement. The GCD runs on to 2, so bolts begin at 2 and 3 and land
/// at 3 and 4 (the one begun at 4 is past the 4.5 s horizon). Contrast,
/// `stop` with no effect: bolts land at 2, 3 and 4.
#[test]
fn the_interrupted_cast_never_lands() {
    let s = run(&def(1.5, STOP, "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [3.0, 4.0]);
    assert_eq!(s.cancels, [(1.5, 0, String::new())]);
    // The cancel names the bolt, not `stop`, the free cast that ran it.
    assert_eq!(s.cancelled, ["bolt"]);
    assert_eq!(s.report.actions["bolt"].cancelled, 1);
    assert_eq!(s.report.actions["bolt"].casts, 2);
    let s = run(&def(1.5, "", "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [2.0, 3.0, 4.0]);
    assert_eq!(s.cancels, []);
    assert_eq!(s.report.actions["bolt"].cancelled, 0);
}

/// The cost stays paid unless `refund`: 90 at 1, then 80 at 2 and 70 at
/// 3. With `refund` the 10 comes back at 1.5 (100), so 90 at 2 and 80
/// at 3.
#[test]
fn refund_gives_the_cost_back() {
    let s = run(&def(1.5, STOP, "", ""), BOLTS, 3.5);
    assert_eq!(
        &s.mana[1..],
        [
            (1.0, ResourceChange::Cost, 90.0),
            (2.0, ResourceChange::Cost, 80.0),
            (3.0, ResourceChange::Cost, 70.0),
        ]
    );
    let s = run(&def(1.5, REFUND, "", ""), BOLTS, 3.5);
    assert_eq!(
        &s.mana[1..],
        [
            (1.0, ResourceChange::Cost, 90.0),
            (1.5, ResourceChange::Gain, 100.0),
            (2.0, ResourceChange::Cost, 90.0),
            (3.0, ResourceChange::Cost, 80.0),
        ]
    );
}

/// With nothing in flight it does nothing: `form` ends at 0.5, while the
/// GCD holds `bolt` back until 1. Bolts land at 2, 3 and 4; no cancel.
#[test]
fn an_idle_actor_is_not_interrupted() {
    let s = run(&def(0.5, STOP, "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [2.0, 3.0, 4.0]);
    assert_eq!(s.cancels, []);
}

/// A channel keeps the segments it landed: `ray` begins at 1 with
/// segments due at 2, 3 and 4; `form` ends at 2.5, so only the one at 2
/// lands, and the cancel says so. The next `ray` begins at 2.5 (the GCD
/// ended at 2) and lands at 3.5, 4.5 and 5.5 — no channel lag, though
/// `channel_lag` is 0.25: the cut channel did not end by landing.
/// Contrast, no effect: landings at 2, 3 and 4, then the lagged next
/// `ray` at 4.25 lands at 5.25.
#[test]
fn a_channel_keeps_what_it_landed() {
    let lag = r#", "channel_lag": { "mean": 0.25 }"#;
    let s = run(&def(2.5, STOP, "", lag), RAYS, 6.0);
    assert_eq!(at(&s.lands), [2.0, 3.5, 4.5, 5.5]);
    assert_eq!(s.cancels, [(2.5, 1, String::new())]);
    assert_eq!(s.cancelled, ["ray"]);
    let s = run(&def(2.5, "", "", lag), RAYS, 6.0);
    assert_eq!(at(&s.lands), [2.0, 3.0, 4.0, 5.25]);
}

/// A cooldown armed at the landing is never armed by a cast that does
/// not land: with `cooldown_from: landing` (10 s) `bolt` begins again at
/// 2 and lands at 3; then the cooldown holds it to 13. Contrast, the
/// cooldown armed at the start (1): no bolt until 11, past the 6 s
/// horizon, so nothing lands at all.
#[test]
fn a_landing_cooldown_stays_unarmed() {
    let landing = r#", "cooldown": 10, "cooldown_from": "landing""#;
    let s = run(&def(1.5, STOP, landing, ""), BOLTS, 6.0);
    assert_eq!(at(&s.lands), [3.0]);
    let start = r#", "cooldown": 10"#;
    let s = run(&def(1.5, STOP, start, ""), BOLTS, 6.0);
    assert_eq!(at(&s.lands), Vec::<f64>::new());
}

/// The key parses (`refund` defaults to false), round-trips, and an
/// unknown field fails closed.
#[test]
fn the_key_parses_and_round_trips() {
    let e: EffectDef = serde_json::from_str(STOP).unwrap();
    assert_eq!(
        e,
        EffectDef::InterruptCast(InterruptCast {
            refund: false,
            actions: Vec::new(),
            gcd_after: None
        })
    );
    let e: EffectDef = serde_json::from_str(REFUND).unwrap();
    assert_eq!(
        e,
        EffectDef::InterruptCast(InterruptCast {
            refund: true,
            actions: Vec::new(),
            gcd_after: None
        })
    );
    let back: EffectDef = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
    assert_eq!(back, e);
    let bad = serde_json::from_str::<EffectDef>(r#"{ "interrupt_cast": { "refnud": true } }"#)
        .unwrap_err()
        .to_string();
    assert!(bad.contains("refnud"), "{bad}");
}

/// `actions` limits it to the casts named: `only: ["ray"]` leaves the
/// bolt begun at 1 alone (it lands at 2, then 3 and 4, as with no
/// effect), while `only: ["bolt"]` cuts it as before.
#[test]
fn actions_limits_what_it_interrupts() {
    let ray_only = r#"{ "interrupt_cast": { "actions": ["ray"] } }"#;
    let s = run(&def(1.5, ray_only, "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [2.0, 3.0, 4.0]);
    assert_eq!(s.cancels, []);
    let bolt_only = r#"{ "interrupt_cast": { "actions": ["bolt"] } }"#;
    let s = run(&def(1.5, bolt_only, "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [3.0, 4.0]);
}

/// An unknown action in `actions` fails closed at compile, naming the
/// owner.
#[test]
fn an_unknown_action_fails_closed() {
    let bad = r#"{ "interrupt_cast": { "actions": ["blot"] } }"#;
    let e = try_run(&def(1.5, bad, "", ""), BOLTS, 4.5).err().unwrap();
    assert!(
        e.contains("action `stop`: unknown action `blot` in an `interrupt_cast` effect"),
        "{e}"
    );
}

/// A fixture of the test's own: `go` applies `form` (`form_extra`
/// added) and `tick` (ends at 1.2, waking a decision); `form`
/// free-casts `stop` (its effects `stop`) when it ends; `actions` adds
/// actions.
fn own_def(form_extra: &str, stop: &str, actions: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 }},
          "resources": {{ "mana": {{ "max": "100", "regen_per_sec": "0" }} }},
          "actions": {{
            "go": {{ "cast_time": "0", "cooldown": 100, "apply_buff": ["form", "tick"] }},
            "stop": {{ "cast_time": "0", "effects": [ {stop} ] }},
            {actions} }},
          "buffs": {{ "form": {{ "expire_action": "stop" {form_extra} }},
                      "tick": {{ "duration": 1.2 }} }},
          "damage_objective": "hit" }}"#
    )
}

const BOLT: &str = r#""bolt": { "cast_time": "1", "cost": { "mana": 10 }, "damage": {} }"#;

/// An in-cast action does not take the outer cast's place: `zap`
/// (instant, off the GCD, 30 mana) runs inside the bolt begun at 1, at
/// the decision `tick`'s end wakes (90, then 60 at 1.2). `form` ends at 1.5 and interrupts the bolt with
/// `refund`: the bolt's 10 comes back (70), and the cancel names it.
#[test]
fn an_in_cast_action_leaves_the_outer_casts_refund() {
    let zap = r#""zap": { "cast_time": "0", "gcd": 0, "cooldown": 100, "cost": { "mana": 30 } }"#;
    let def = own_def(r#", "duration": 1.5"#, REFUND, &format!("{BOLT}, {zap}"));
    let rules = r#"{ "action": "go" },
                   { "action": "zap", "while_casting": true, "when": "casting.bolt" },
                   { "action": "bolt" }"#;
    let s = run(&def, rules, 1.9);
    assert_eq!(
        &s.mana[1..],
        [
            (1.0, ResourceChange::Cost, 90.0),
            (1.2, ResourceChange::Cost, 60.0),
            (1.5, ResourceChange::Gain, 70.0),
        ]
    );
    assert_eq!(s.cancelled, ["bolt"]);
}

/// A cast whose own cost ends the form is interrupted by it: the bolt
/// begun at 1 pays the last 100 mana, `form` ends (`ends_when_empty`)
/// and its `stop` interrupts that bolt, which never lands. Contrast,
/// `stop` with no effect: it lands at 2.
#[test]
fn a_cost_that_ends_the_form_interrupts_its_own_cast() {
    let bolt = r#""bolt": { "cast_time": "1", "cost": { "mana": 100 }, "damage": {} }"#;
    let form = r#", "duration": 50, "ends_when_empty": "mana""#;
    let s = run(&own_def(form, STOP, bolt), BOLTS, 4.0);
    assert_eq!(at(&s.lands), Vec::<f64>::new());
    assert_eq!(s.cancels, [(1.0, 0, String::new())]);
    assert_eq!(s.cancelled, ["bolt"]);
    let s = run(&own_def(form, "", bolt), BOLTS, 4.0);
    assert_eq!(at(&s.lands), [2.0]);
}

/// An instant opening segment can interrupt its own channel: `ray`'s
/// segment 0 (instant) lands at 0 and interrupts; its timed segments
/// (due at 1 and 2) never land. Contrast, no effect: 0, 1 and 2.
#[test]
fn an_instant_opener_can_interrupt_its_channel() {
    let ray = |fx: &str| {
        format!(
            r#""ray": {{ "segments": [ {{ "duration": 0, "damage": {{}}, "effects": [ {fx} ] }},
                                      {{ "duration": 1, "damage": {{}} }},
                                      {{ "duration": 1, "damage": {{}} }} ] }}"#
        )
    };
    let rules = r#"{ "action": "ray", "when": "time < 0.5" }"#;
    let s = run(&own_def(r#", "duration": 1"#, "", &ray(STOP)), rules, 4.0);
    assert_eq!(at(&s.lands), [0.0]);
    assert_eq!(s.cancels, [(0.0, 1, String::new())]);
    let s = run(&own_def(r#", "duration": 1"#, "", &ray("")), rules, 4.0);
    assert_eq!(at(&s.lands), [0.0, 1.0, 2.0]);
}

/// Later effects in the list read the world after the interruption:
/// `stop` interrupts the bolt begun at 1 (90 mana), then spends
/// `10 * casting.bolt`, which is now 0, so mana stays 90 until the next
/// bolt at 2 (80).
#[test]
fn later_effects_read_the_interrupted_world() {
    let stop = r#"{ "interrupt_cast": {} },
                  { "spend": { "resource": "mana", "amount": "10 * casting.bolt" } }"#;
    let s = run(&own_def(r#", "duration": 1.5"#, stop, BOLT), BOLTS, 2.5);
    assert_eq!(
        &s.mana[1..],
        [
            (1.0, ResourceChange::Cost, 90.0),
            (2.0, ResourceChange::Cost, 80.0),
        ]
    );
}

/// `gcd_after` ends the interrupted cast's GCD at most that long after
/// the interruption (SimulationCraft acts again ~0.2 s after the form's
/// end cuts a cast, not when its GCD would have ended). `bolt` begins at
/// 1 (GCD to 2) and is cut at 1.5; with `gcd_after: 0.25` the next bolt
/// begins at 1.75 and lands at 2.75, then 3.75. With `gcd_after: 2` the
/// GCD's own end (2) comes first: bolts land at 3 and 4, as with none.
#[test]
fn gcd_after_ends_the_gcd_early() {
    let soon = r#"{ "interrupt_cast": { "gcd_after": 0.25 } }"#;
    let s = run(&def(1.5, soon, "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [2.75, 3.75]);
    let late = r#"{ "interrupt_cast": { "gcd_after": 2 } }"#;
    let s = run(&def(1.5, late, "", ""), BOLTS, 4.5);
    assert_eq!(at(&s.lands), [3.0, 4.0]);
}

/// `gcd_after` parses and round-trips; a negative or non-finite one
/// fails closed at compile, naming the owner.
#[test]
fn gcd_after_parses_and_fails_closed() {
    let e: EffectDef =
        serde_json::from_str(r#"{ "interrupt_cast": { "gcd_after": 0.25 } }"#).unwrap();
    assert_eq!(
        e,
        EffectDef::InterruptCast(InterruptCast {
            refund: false,
            actions: Vec::new(),
            gcd_after: Some(0.25)
        })
    );
    let back: EffectDef = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
    assert_eq!(back, e);
    let bad = r#"{ "interrupt_cast": { "gcd_after": -1 } }"#;
    let e = try_run(&def(1.5, bad, "", ""), BOLTS, 4.5).err().unwrap();
    assert!(
        e.contains("action `stop`: `interrupt_cast` `gcd_after` must be finite and >= 0 (got -1)"),
        "{e}"
    );
}

/// `gcd_after` shortens only a GCD the cut cast itself started. `go`
/// (instant) begins at 0 and starts a GCD to 1; `quick` (off the GCD, a
/// 1 s cast, cooldown 100) begins at 0 under it, and `form` ends at 0.5
/// and cuts it with `gcd_after: 0.25`. `go`'s GCD still holds `bolt` to
/// 1: bolts land at 2, 3 and 4. Shortened to 0.75, they would land at
/// 1.75, 2.75 and 3.75.
#[test]
fn gcd_after_leaves_an_earlier_casts_gcd() {
    let soon = r#"{ "interrupt_cast": { "gcd_after": 0.25 } }"#;
    let quick = r#"{ "action": "go" }, { "action": "bolt" }, { "action": "quick" }"#;
    let d = def(0.5, soon, "", "").replacen(
        r#""bolt":"#,
        r#""quick": { "cast_time": "1", "gcd": 0, "cooldown": 100 },
            "bolt":"#,
        1,
    );
    let s = run(&d, quick, 4.5);
    assert_eq!(s.cancelled, ["quick"]);
    assert_eq!(at(&s.lands), [2.0, 3.0, 4.0]);
}
