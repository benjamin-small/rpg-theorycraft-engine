//! `BuffDef::expire_action`: an action free-cast when a buff ENDS — its
//! last instance expires or is removed. SimulationCraft's Breath of
//! Sindragosa (two runes when it ends, however long Killing Machine
//! extended it) and Enduring Strength (strength when Pillar of Frost
//! ends). Every pin is hand-derived from the schedule in its comment,
//! with a contrast run that changes only the setting under test.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, ResourceChange, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "buckets": { "amp": { "fold": "sum" } },
             "pipeline": [ { "name": "hit", "expr": "dmg * (1 + amp)" } ],
             "objectives": ["hit"] }"#,
    )
    .unwrap()
}

/// `breath` (a 5 s buff, `buff_extra` appended) applied by `cast` (a 1 s
/// cast, so up 1 → 6); `boom` gains `10 + 100 × buff.breath` of `rp`
/// (10 when it sees the buff down); `stretch` extends the buff by 2 s,
/// `clear` removes it, `again` reapplies it, `pop` removes a stack; every
/// action is a 1 s cast and `wait` does nothing. Returns the instants
/// `boom` was cast (and what cast it), and the `rp` amounts traced at its
/// gains, or the error.
fn run(buff_extra: &str, rules: &str, secs: f64, mode: sim::Mode) -> Result<Runs, String> {
    let def = format!(
        r#"{{ "resources": {{ "rp": {{ "max": "1000", "regen_per_sec": "0", "initial": "0" }} }},
          "actions": {{
            "cast": {{ "cast_time": "1", "apply_buff": ["breath"] }},
            "boom": {{ "cast_time": "0", "gain": {{ "rp": "10 + 100 * buff.breath" }},
                      "damage": {{ "stats": {{}} }} }},
            "stretch": {{ "cast_time": "1",
                         "effects": [ {{ "extend_buff": {{ "buff": "breath", "by": 2.0 }} }} ] }},
            "clear": {{ "cast_time": "1", "effects": [ {{ "remove_buff": "breath" }} ] }},
            "pop": {{ "cast_time": "1", "effects": [ {{ "remove_stack": "breath" }} ] }},
            "again": {{ "cast_time": "1", "apply_buff": ["breath"] }},
            "wait": {{ "cast_time": "1" }} }},
          "buffs": {{ "breath": {{ "duration": 5.0,
                                   "contributions": [ {{ "bucket": "amp", "value": 1.0 }} ]
                                   {buff_extra} }} }},
          "damage_objective": "hit" }}"#
    );
    run_def(&def, rules, secs, mode)
}

/// [`run`] on a whole SimDef (JSON), the same events collected.
fn run_def(def: &str, rules: &str, secs: f64, mode: sim::Mode) -> Result<Runs, String> {
    let plan = plan::compile(&game()).unwrap();
    let simdef: SimDef = serde_json::from_str(def).map_err(|e| e.to_string())?;
    let rotation: Rotation =
        serde_json::from_str(&format!(r#"{{ "rules": [ {rules} ] }}"#)).unwrap();
    let sp = sim::compile(&plan, &simdef, &rotation).map_err(|e| e.to_string())?;
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {secs} }} ] }}"#
    ))
    .unwrap();
    let mut out = Runs::default();
    let report =
        sim::run_with_events(
            &plan,
            &sp,
            &build,
            &scenario,
            mode,
            0,
            |e: SimEvent<'_>| match e.kind {
                SimEventKind::CastStarted {
                    action: "boom",
                    triggered_by,
                    ..
                } => out
                    .booms
                    .push((e.time, triggered_by.unwrap_or("").to_string())),
                SimEventKind::ResourceChanged {
                    resource: "rp",
                    change: ResourceChange::Gain,
                    amount,
                    ..
                } => out.rp.push(amount),
                _ => {}
            },
        )
        .map_err(|e| e.to_string())?;
    out.damage = report.total.total_damage;
    Ok(out)
}

#[derive(Debug, Default)]
struct Runs {
    booms: Vec<(f64, String)>,
    rp: Vec<f64>,
    damage: f64,
}

const MC: sim::Mode = sim::Mode::MonteCarlo {
    iterations: 1,
    seed: 1,
};
const ON: &str = r#", "expire_action": "boom""#;
const ONCE: &str = r#"{ "action": "cast", "when": "time < 1" }, { "action": "wait" }"#;

/// Up 1 → 6: `boom` is free-cast at 6, by `breath`, and reads the buff
/// already down: it gains 10, not 110, and deals 100, without the
/// buff's `amp` (200). Contrast without the key: no `boom`, no damage,
/// no gain.
#[test]
fn the_action_is_cast_when_the_buff_expires() {
    let r = run(ON, ONCE, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(6.0, "breath".to_string())]);
    assert_eq!(r.rp, [10.0]);
    assert_eq!(r.damage, 100.0);
    let r = run("", ONCE, 10.0, MC).unwrap();
    assert!(r.booms.is_empty() && r.rp.is_empty());
    assert_eq!(r.damage, 0.0);
}

/// An extension moves it: `stretch` lands at 2 (+2 s), so the buff ends
/// and `boom` is cast at 8, not 6.
#[test]
fn an_extension_moves_the_cast() {
    let rules = r#"{ "action": "cast", "when": "time < 1" },
        { "action": "stretch", "when": "time < 2" }, { "action": "wait" }"#;
    let r = run(ON, rules, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(8.0, "breath".to_string())]);
}

/// A removal ends the buff too: `clear` lands at 2 and `boom` is cast
/// there, without the buff's `amp` (100, not 200). A reapplication does not: `again` lands at 2 and refreshes the
/// window (to 7), so the one `boom` is at 7.
#[test]
fn a_removal_casts_it_and_a_refresh_does_not() {
    let rules = r#"{ "action": "cast", "when": "time < 1" },
        { "action": "clear", "when": "time < 2" }, { "action": "wait" }"#;
    let r = run(ON, rules, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(2.0, "breath".to_string())]);
    assert_eq!(r.damage, 100.0);
    let rules = r#"{ "action": "cast", "when": "time < 1" },
        { "action": "again", "when": "time < 2" }, { "action": "wait" }"#;
    let r = run(ON, rules, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(7.0, "breath".to_string())]);
}

/// Only the LAST stack ends the buff: two stacks (applied by `cast` at
/// 1 and `again` at 2, refreshing to 7), `pop` at 3 leaves one: no
/// `boom` until the survivor expires at 7. Contrast `pop` twice (3, 4):
/// `boom` at 4.
#[test]
fn only_the_last_stack_ends_it() {
    let stacks = r#", "expire_action": "boom", "max_stacks": 2, "on_reapply": "add_refresh_all""#;
    let rules = r#"{ "action": "cast", "when": "time < 1" },
        { "action": "again", "when": "time < 2" },
        { "action": "pop", "when": "time < 3" }, { "action": "wait" }"#;
    let r = run(stacks, rules, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(7.0, "breath".to_string())]);
    let rules = r#"{ "action": "cast", "when": "time < 1" },
        { "action": "again", "when": "time < 2" },
        { "action": "pop", "when": "time < 4" }, { "action": "wait" }"#;
    let r = run(stacks, rules, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(4.0, "breath".to_string())]);
}

/// Independent instances end one by one, and only the last is an end:
/// `cast` at 0 (up 1 → 6) and `again` at 1 (up 2 → 7): the first
/// instance's expiry at 6 casts nothing, the second's at 7 casts `boom`.
#[test]
fn an_instance_expiring_while_others_stay_up_is_not_an_end() {
    let independent =
        r#", "expire_action": "boom", "max_stacks": 2, "on_reapply": "add_independent""#;
    let rules = r#"{ "action": "cast", "when": "time < 1" },
        { "action": "again", "when": "time < 2" }, { "action": "wait" }"#;
    let r = run(independent, rules, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(7.0, "breath".to_string())]);
}

/// A buff still up at the horizon has not ended: a 5 s fight (up 1 → 6)
/// casts nothing.
#[test]
fn the_horizon_is_not_an_end() {
    let r = run(ON, ONCE, 5.0, MC).unwrap();
    assert!(r.booms.is_empty());
}

/// Expected mode casts it at the same instant.
#[test]
fn expected_mode_matches() {
    let r = run(ON, ONCE, 10.0, sim::Mode::Expected).unwrap();
    assert_eq!(r.booms, [(6.0, "breath".to_string())]);
    assert_eq!(r.damage, 100.0);
}

/// Fail closed at compile, naming the buff: an unknown action; an
/// `ev_uptime: expected` buff (no window to end); an expire action that
/// removes its own buff (a cycle).
#[test]
fn bad_expire_actions_fail_closed() {
    let e = run(r#", "expire_action": "nope""#, ONCE, 10.0, MC).unwrap_err();
    assert!(
        e.contains("buff `breath` expire_action") && e.contains("nope"),
        "{e}"
    );
    // The fixture's other actions remove and extend `breath`, which an
    // expected-uptime buff refuses on its own: a minimal config instead.
    let def = r#"{ "actions": { "cast": { "cast_time": "1", "apply_buff": ["breath"] },
                               "boom": { "cast_time": "0" } },
                   "buffs": { "breath": { "duration": 5.0, "expire_action": "boom",
                                          "ev_uptime": "expected" } },
                   "damage_objective": "hit" }"#;
    let simdef: SimDef = serde_json::from_str(def).unwrap();
    let rotation: Rotation =
        serde_json::from_str(r#"{ "rules": [ { "action": "cast" } ] }"#).unwrap();
    let e = sim::compile(&plan::compile(&game()).unwrap(), &simdef, &rotation)
        .unwrap_err()
        .to_string();
    assert!(e.contains("buff `breath` expire_action"), "{e}");
    let e = run(r#", "expire_action": "clear""#, ONCE, 10.0, MC).unwrap_err();
    assert!(
        e.contains("buff `breath` expire_action") && e.contains("cycle"),
        "{e}"
    );
}

/// `breath` (1 → 6) ends and free-casts `boom`, whose hit procs roll
/// (`free_cast_procs`); `procs` are added as given. `boom` deals 100.
fn proc_def(boom_extra: &str, procs: &str) -> String {
    format!(
        r#"{{ "actions": {{
            "cast": {{ "cast_time": "1", "apply_buff": ["breath"] }},
            "boom": {{ "cast_time": "0", "damage": {{ "stats": {{}} }} {boom_extra} }},
            "zap": {{ "cast_time": "0", "free_cast_procs": true,
                     "damage": {{ "stats": {{}} }} }},
            "wait": {{ "cast_time": "1" }} }},
          "buffs": {{ "breath": {{ "duration": 5.0, "expire_action": "boom" }} }},
          "procs": {{ {procs} }},
          "damage_objective": "hit" }}"#
    )
}

const FCP: &str = r#", "free_cast_procs": true"#;
/// A guaranteed zero-ICD hit proc on `boom` that reapplies `breath` and
/// removes it at once: the removal ends `breath` again, which casts
/// `boom` again, without end.
const REAPPLY_REMOVE: &str = r#""again": { "trigger": "on_hit", "chance": "1", "actions": ["boom"],
    "effects": [ { "apply_buff": "breath" }, { "remove_buff": "breath" } ] }"#;

/// A buff's end re-ending itself through hit procs fails closed at
/// compile (it recursed without bound in Monte Carlo): the end's action
/// rolls a hit proc that reapplies and removes the buff, directly or
/// through a further free cast (`boom` -> proc -> `zap` -> proc ->
/// remove). Contrasts that cannot cycle compile and run in Monte Carlo,
/// one `boom` at 6: `boom` without `free_cast_procs` (it rolls nothing),
/// and the proc filtered to another action.
#[test]
fn an_end_re_ending_through_hit_procs_fails_closed() {
    let e = run_def(&proc_def(FCP, REAPPLY_REMOVE), ONCE, 10.0, MC).unwrap_err();
    assert!(
        e.contains("buff `breath` expire_action") && e.contains("cycle"),
        "{e}"
    );
    let chain = r#""to_zap": { "trigger": "on_crit", "chance": "1", "actions": ["boom"],
            "effects": [ { "cast_action": "zap" } ] },
        "from_zap": { "trigger": "on_non_crit", "chance": "1", "actions": ["zap"],
            "effects": [ { "apply_buff": "breath" }, { "remove_stack": "breath" } ] }"#;
    let e = run_def(&proc_def(FCP, chain), ONCE, 10.0, MC).unwrap_err();
    assert!(e.contains("cycle") && e.contains("zap"), "{e}");
    // A `delayed_cast` landing at once is the same cast; a later one
    // would end `breath` at a later instant, which is no cycle: it
    // compiles and runs.
    let delayed = |after: &str| {
        chain.replace(
            r#"{ "cast_action": "zap" }"#,
            &format!(r#"{{ "delayed_cast": {{ "action": "zap", "after": {after} }} }}"#),
        )
    };
    let e = run_def(&proc_def(FCP, &delayed("0")), ONCE, 10.0, MC).unwrap_err();
    assert!(e.contains("cycle") && e.contains("zap"), "{e}");
    run_def(&proc_def(FCP, &delayed("1.0")), ONCE, 10.0, MC).unwrap();

    let r = run_def(&proc_def("", REAPPLY_REMOVE), ONCE, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(6.0, "breath".to_string())]);
    assert_eq!(r.damage, 100.0);
    let filtered = REAPPLY_REMOVE.replace(r#""actions": ["boom"]"#, r#""actions": ["zap"]"#);
    let r = run_def(&proc_def(FCP, &filtered), ONCE, 10.0, MC).unwrap();
    assert_eq!(r.booms, [(6.0, "breath".to_string())]);
    assert_eq!(r.damage, 100.0);
}
