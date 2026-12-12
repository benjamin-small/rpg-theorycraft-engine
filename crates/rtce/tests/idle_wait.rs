//! `SimDefaults::idle_wait`: how a FREE actor (no cast, GCD and
//! channel lag over) whose decision started nothing waits for its next
//! one — SimulationCraft's idle behaviour, measured black box on
//! Subtlety Rogue. A cost-gated wait re-checks a lag after the cost is
//! payable; any other wait polls every `poll` seconds from its start;
//! a cooldown coming ready is still checked exactly; and nothing else
//! starts a rotation cast meanwhile. Every pin is hand-derived from the
//! schedule in its comment, with a contrast run that changes only the
//! setting under test.
//!
//! The fixture is a one-stat game, `hit = dmg`, `dmg = 100`, with one
//! resource, `energy`: max 100, starting at 0, regenerating 10 a second.
//! `strike` is an instant on a 1 s GCD costing 50 energy.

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

const EV: sim::Mode = sim::Mode::Expected;
const MC: sim::Mode = sim::Mode::MonteCarlo {
    iterations: 1,
    seed: 7,
};

/// Every rotation cast start of `iteration` over `seconds` as `(time,
/// action)` (free casts — swings — left out).
fn starts(
    simdef: &str,
    rotation: &str,
    mode: sim::Mode,
    iteration: u32,
    seconds: f64,
) -> Vec<(f64, String)> {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    starts_of(&plan, &sp, mode, iteration, seconds)
}

fn starts_of(
    plan: &plan::Plan,
    sp: &sim::SimPlan,
    mode: sim::Mode,
    iteration: u32,
    seconds: f64,
) -> Vec<(f64, String)> {
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut out = Vec::new();
    sim::run_with_events(
        plan,
        sp,
        &build,
        &scenario,
        mode,
        iteration,
        |e: SimEvent<'_>| {
            if let SimEventKind::CastStarted {
                action,
                triggered_by: None,
                ..
            } = e.kind
            {
                out.push((e.time, action.to_string()));
            }
        },
    )
    .unwrap();
    out
}

fn times(s: &[(f64, String)], action: &str) -> Vec<f64> {
    s.iter()
        .filter(|(_, a)| a == action)
        .map(|(t, _)| *t)
        .collect()
}

/// `got` equals `want` element-wise to 1e-6 (sums of decimal steps, and
/// a poll's 1 ns settle).
#[track_caller]
fn close(got: &[f64], want: &[f64]) {
    assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() < 1e-6, "{got:?} vs {want:?}");
    }
}

/// `defaults` is the defaults block's body after `gcd`; `extra` adds
/// top-level keys (actions go through `actions`).
fn def(defaults: &str, actions: &str, extra: &str) -> String {
    format!(
        r#"{{ "defaults": {{ "gcd": 1 {defaults} }},
          "resources": {{ "energy": {{ "max": "100", "initial": "0", "regen_per_sec": "10" }},
                         "charge": {{ "max": "1", "initial": "0", "regen_per_sec": "{CHARGE_REGEN}" }} }},
          "actions": {{
            "strike": {{ "cast_time": "0", "cost": {{ "energy": 50 }}, "damage": {{}} }} {actions} }}
          {extra},
          "damage_objective": "hit" }}"#
    )
}

/// `charge`: a cooldown modelled as a resource, max 1, starting at 0;
/// nothing costs it unless a test says so.
const CHARGE_REGEN: &str = "0.5";

/// The block under test: polls every 0.1 s, a fixed 0.1 s lag.
const IDLE: &str = r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.1 }"#;

const STRIKE: &str = r#"{ "rules": [ { "action": "strike" } ] }"#;

/// Cost-gated: energy reaches 50 at 5.0, so `strike` is cast the lag
/// later, 5.1; it leaves 51 − 50 = 1, and 50 again at 5.1 + 4.9 = 10.0:
/// 10.1. Both modes (`lag_stddev` 0: Monte Carlo draws exactly the
/// mean). Contrast, no block: at the payable instants, 5.0 and 10.0.
#[test]
fn a_cost_gated_wait_casts_the_lag_after_the_cost_is_payable() {
    for mode in [EV, MC] {
        let s = starts(&def(IDLE, "", ""), STRIKE, mode, 0, 12.0);
        close(&times(&s, "strike"), &[5.1, 10.1]);
        let s = starts(&def("", "", ""), STRIKE, mode, 0, 12.0);
        close(&times(&s, "strike"), &[5.0, 10.0]);
    }
}

/// A swing at 2.0 grants 30 energy: 20 + 30 = 50, payable at once. The
/// swing starts nothing itself; the check moves to 2.0 + lag = 2.1.
/// Contrast, no block: at the swing, 2.0. A smaller gain (10 → 30 at
/// 2.0) moves the payable instant to 4.0: 4.1. Either way earlier than
/// the 5.1 the wait was first armed for.
#[test]
fn a_gain_mid_wait_rearms_the_check_but_casts_nothing_itself() {
    let melee = |gain: u32| {
        format!(r#", "melee": {{ "cast_time": "0", "gcd": 0, "gain": {{ "energy": {gain} }} }}"#)
    };
    let swing = r#", "swings": { "mh": { "action": "melee", "period": 100, "start": 2 } }"#;
    for mode in [EV, MC] {
        let s = starts(&def(IDLE, &melee(30), swing), STRIKE, mode, 0, 3.0);
        close(&times(&s, "strike"), &[2.1]);
        let s = starts(&def("", &melee(30), swing), STRIKE, mode, 0, 3.0);
        close(&times(&s, "strike"), &[2.0]);
        let s = starts(&def(IDLE, &melee(10), swing), STRIKE, mode, 0, 5.0);
        close(&times(&s, "strike"), &[4.1]);
    }
}

/// Condition-gated: `open` (free, GCD 1.05) at 0; `strike` (here free
/// too) waits for `time >= 1.26`. The wait starts at the GCD's end,
/// 1.05, and polls at 1.15, 1.25, 1.35: `strike` at 1.35 — on the
/// wait's own grid, not one from 0 (1.3). A swing at 1.27 starts
/// nothing. Contrast, no block: at the swing, 1.27.
#[test]
fn a_condition_gated_wait_polls_from_its_start() {
    let actions = r#", "open": { "cast_time": "0", "gcd": 1.05, "damage": {} },
        "free": { "cast_time": "0", "damage": {} },
        "melee": { "cast_time": "0", "gcd": 0 }"#;
    let swing = r#", "swings": { "mh": { "action": "melee", "period": 100, "start": 1.27 } }"#;
    let rot = r#"{ "rules": [ { "action": "open", "when": "casts.open < 1" },
                              { "action": "free", "when": "and(casts.free < 1, time >= 1.26)" } ] }"#;
    for mode in [EV, MC] {
        let s = starts(&def(IDLE, actions, swing), rot, mode, 0, 3.0);
        close(&times(&s, "open"), &[0.0]);
        close(&times(&s, "free"), &[1.35]);
        let s = starts(&def("", actions, swing), rot, mode, 0, 3.0);
        close(&times(&s, "free"), &[1.27]);
    }
}

/// A poll sees an event at its own instant even when rounding puts the
/// event a hair later: `open` (GCD 0.7) applies `b` for 0.8 s; `free`
/// waits for `b` to drop. The wait starts at 0.7, and its first poll —
/// `0.7 + 0.1`, which is `0.7999999999999999` in floating point — still
/// lands after the expiry at `0.8`: `free` at 0.8, not 0.9. Contrast,
/// no block: at the expiry, 0.8.
#[test]
fn a_poll_sees_an_event_at_its_own_instant() {
    let actions = r#", "open": { "cast_time": "0", "gcd": 0.7, "damage": {},
                       "effects": [ { "apply_buff": "b" } ] },
        "free": { "cast_time": "0", "damage": {} }"#;
    let buffs = r#", "buffs": { "b": { "duration": 0.8 } }"#;
    let rot = r#"{ "rules": [ { "action": "open", "when": "casts.open < 1" },
                              { "action": "free", "when": "and(casts.free < 1, stacks.b == 0)" } ] }"#;
    for idle in [IDLE, ""] {
        let s = starts(&def(idle, actions, buffs), rot, EV, 0, 2.0);
        close(&times(&s, "free"), &[0.8]);
    }
}

/// Cooldown-gated: `cd` (free, 3 s cooldown) is checked exactly when it
/// comes ready — 0, 3, 6, 9, bit for bit — with no lag and off the
/// poll grid (the waits start at the GCD's end, 1.0 + k·0.1 never lands
/// on 3.0 exactly).
#[test]
fn a_cooldown_wait_stays_exact() {
    let actions = r#", "cd": { "cast_time": "0", "cooldown": 3, "damage": {} }"#;
    let rot = r#"{ "rules": [ { "action": "cd" } ] }"#;
    for mode in [EV, MC] {
        let s = starts(&def(IDLE, actions, ""), rot, mode, 0, 10.0);
        assert_eq!(times(&s, "cd"), [0.0, 3.0, 6.0, 9.0], "{mode:?}");
    }
}

/// While the GCD holds the actor it is not idle: a cost payable before
/// the GCD ends is cast at its end exactly. `open` (free) at 0 locks to
/// 1.0; `cheap` (cost 5, payable at 0.5) is cast at 1.0, then every GCD
/// (1.0 → 5 left, 15 at 2.0). A cost payable only after the GCD's end
/// starts an idle wait there: `dear` (cost 15) is payable at 1.5 and
/// cast at 1.6 — not at 1.5 by a wake scheduled inside the GCD.
#[test]
fn the_gcd_lock_is_not_an_idle_wait() {
    let actions = r#", "open": { "cast_time": "0", "damage": {} },
        "cheap": { "cast_time": "0", "cost": { "energy": 5 }, "damage": {} },
        "dear": { "cast_time": "0", "cost": { "energy": 15 }, "damage": {} }"#;
    let rot = |a: &str| {
        format!(
            r#"{{ "rules": [ {{ "action": "open", "when": "casts.open < 1" }},
                            {{ "action": "{a}", "when": "casts.{a} < 2" }} ] }}"#
        )
    };
    let s = starts(&def(IDLE, actions, ""), &rot("cheap"), EV, 0, 5.0);
    assert_eq!(times(&s, "cheap"), [1.0, 2.0]);
    let s = starts(&def(IDLE, actions, ""), &rot("dear"), EV, 0, 1.7);
    close(&times(&s, "dear"), &[1.6]);
    let s = starts(&def("", actions, ""), &rot("dear"), EV, 0, 1.7);
    close(&times(&s, "dear"), &[1.5]);
}

/// `resources` names the resources a cost-gated wait lags on; a cost
/// short of any other is waited for like a cooldown. `big` costs one
/// `charge` (payable at 2.0) and 10 energy (payable at 1.0): listing
/// only `energy`, `big` is cast at 2.0 exactly; with every resource
/// lagged (no list), 2.1. `both` costs one `charge` and 30 energy
/// (payable at 3.0): energy binds, so 3.1 either way.
#[test]
fn unlisted_resources_wait_like_cooldowns() {
    let actions = r#", "big": { "cast_time": "0", "cost": { "charge": 1, "energy": 10 }, "damage": {} },
        "both": { "cast_time": "0", "cost": { "charge": 1, "energy": 30 }, "damage": {} }"#;
    let listed = r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.1, "resources": ["energy"] }"#;
    let rot = |a: &str| format!(r#"{{ "rules": [ {{ "action": "{a}" }} ] }}"#);
    for mode in [EV, MC] {
        let s = starts(&def(listed, actions, ""), &rot("big"), mode, 0, 2.5);
        assert_eq!(times(&s, "big"), [2.0], "{mode:?}");
        let s = starts(&def(IDLE, actions, ""), &rot("big"), mode, 0, 2.5);
        close(&times(&s, "big"), &[2.1]);
        let s = starts(&def(listed, actions, ""), &rot("both"), mode, 0, 3.5);
        close(&times(&s, "both"), &[3.1]);
    }
}

/// A cooldown brought ready mid-wait is still acted on at once: `big`
/// waits on `charge` (unlisted: like a cooldown), ready at 2.0, but a
/// swing at 1.3 grants 0.5 charge (0.65 + 0.5 ≥ 1): `big` at 1.3
/// exactly, as with no block — not at the wake armed for 2.0, nor on a
/// lag or a poll.
#[test]
fn a_cooldown_brought_ready_mid_wait_is_acted_on_at_once() {
    let actions = r#", "big": { "cast_time": "0", "cost": { "charge": 1, "energy": 10 }, "damage": {} },
        "melee": { "cast_time": "0", "gcd": 0, "gain": { "charge": 0.5 } }"#;
    let swing = r#", "swings": { "mh": { "action": "melee", "period": 100, "start": 1.3 } }"#;
    let listed = r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.1, "resources": ["energy"] }"#;
    let rot = r#"{ "rules": [ { "action": "big" } ] }"#;
    for mode in [EV, MC] {
        for idle in [listed, ""] {
            let s = starts(&def(idle, actions, swing), rot, mode, 0, 1.9);
            assert_eq!(times(&s, "big"), [1.3], "{mode:?} {idle}");
        }
    }
}

/// A cost wait whose rule's `when` stops holding mid-wait does not
/// evaluate the cost again: `open` (once, GCD 1) applies `b` for 2 s;
/// `g` (`stacks.b > 0`) waits for `50 / stacks.b` energy, payable at
/// 5.0. `b` expires at 2.0, where re-arming the wait would divide by
/// zero; the run instead goes on, and `g` is never cast.
#[test]
fn a_cost_wait_rechecks_its_rules_when_before_its_cost() {
    let actions = r#", "open": { "cast_time": "0", "damage": {},
                       "effects": [ { "apply_buff": "b" } ] },
        "g": { "cast_time": "0", "cost": { "energy": "50 / stacks.b" }, "damage": {} }"#;
    let buffs = r#", "buffs": { "b": { "duration": 2 } }"#;
    let rot = r#"{ "rules": [ { "action": "open", "when": "casts.open < 1" },
                              { "action": "g", "when": "stacks.b > 0" } ] }"#;
    for mode in [EV, MC] {
        let s = starts(&def(IDLE, actions, buffs), rot, mode, 0, 6.0);
        assert_eq!(times(&s, "open"), [0.0], "{mode:?}");
        assert!(times(&s, "g").is_empty(), "{mode:?}");
    }
}

/// A cooldown wake superseded by an earlier one starts nothing later:
/// `chg` (once, off the GCD) waits on `charge`, ready at 2.0; a swing at
/// 1.3 fills it, and `chg` is cast then. `e` (19.5 energy, payable at
/// 1.95) then waits the lag: 2.05 — the wake once armed for `chg` at
/// 2.0 is spent and must not cast `e` early.
#[test]
fn a_superseded_cooldown_wake_starts_nothing() {
    let actions = r#", "chg": { "cast_time": "0", "gcd": 0, "cost": { "charge": 1 }, "damage": {} },
        "e": { "cast_time": "0", "cost": { "energy": 19.5 }, "damage": {} },
        "melee": { "cast_time": "0", "gcd": 0, "gain": { "charge": 0.5 } }"#;
    let swing = r#", "swings": { "mh": { "action": "melee", "period": 100, "start": 1.3 } }"#;
    let listed = r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.1, "resources": ["energy"] }"#;
    let rot = r#"{ "rules": [ { "action": "chg", "when": "casts.chg < 1" },
                              { "action": "e", "when": "casts.e < 1" } ] }"#;
    for mode in [EV, MC] {
        let s = starts(&def(listed, actions, swing), rot, mode, 0, 3.0);
        assert_eq!(times(&s, "chg"), [1.3], "{mode:?}");
        close(&times(&s, "e"), &[2.05]);
    }
}

/// A gain that leaves an unlisted resource the last blocker turns the
/// lagged wait exact: `both` (30 energy, payable at 3.0; one `charge`,
/// at 2.0) waits on energy, but a swing at 1.95 grants 15 (19.5 + 15 ≥
/// 30): only `charge` holds it now, so it is cast at 2.0 exactly — not
/// at the swing plus the lag, 2.05.
#[test]
fn a_gain_that_leaves_a_cooldown_binding_makes_the_wait_exact() {
    let actions = r#", "both": { "cast_time": "0", "cost": { "charge": 1, "energy": 30 }, "damage": {} },
        "melee": { "cast_time": "0", "gcd": 0, "gain": { "energy": 15 } }"#;
    let swing = r#", "swings": { "mh": { "action": "melee", "period": 100, "start": 1.95 } }"#;
    let listed = r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.1, "resources": ["energy"] }"#;
    let rot = r#"{ "rules": [ { "action": "both", "when": "casts.both < 1" } ] }"#;
    for mode in [EV, MC] {
        let s = starts(&def(listed, actions, swing), rot, mode, 0, 3.5);
        assert_eq!(times(&s, "both"), [2.0], "{mode:?}");
    }
}

/// [`IDLE`] with `nudges`.
fn nudged(nudges: &str) -> String {
    format!(r#", "idle_wait": {{ "poll": 0.1, "lag_mean": 0.1, "nudges": {{ {nudges} }} }}"#)
}

/// `e` (free, once) above `strike`: whatever makes the wait for
/// `strike`'s cost look again once `when` holds casts it.
fn e_once(when: &str) -> String {
    format!(
        r#"{{ "rules": [ {{ "action": "e", "when": "and(casts.e < 1, {when})" }},
                        {{ "action": "strike" }} ] }}"#
    )
}

const E: &str = r#", "e": { "cast_time": "0", "damage": {} }"#;

/// A listed buff's change is acted on a lag later: a swing at 2.0
/// applies `omen` for 1 s, and `e` needs it up (2.1), or, once seen,
/// down (3.0 + 0.1). Unlisted, the wait for `strike` looks at 5.1 only:
/// `e` finds `omen` down then, and never sees it up.
#[test]
fn a_listed_buffs_change_nudges() {
    let actions = format!(
        r#"{E}, "melee": {{ "cast_time": "0", "gcd": 0, "effects": [ {{ "apply_buff": "omen" }} ] }}"#
    );
    let extra = r#", "buffs": { "omen": { "duration": 1 } },
        "swings": { "mh": { "action": "melee", "period": 100, "start": 2 } }"#;
    let listed = nudged(r#""buffs": ["omen"]"#);
    let up = e_once("stacks.omen > 0");
    let down = e_once("time > 2 + stacks.omen");
    for mode in [EV, MC] {
        let at = |idle: &str, rot: &str| {
            times(&starts(&def(idle, &actions, extra), rot, mode, 0, 6.0), "e")
        };
        close(&at(&listed, &up), &[2.1]);
        close(&at(&listed, &down), &[3.1]);
        close(&at(IDLE, &up), &[]);
        close(&at(IDLE, &down), &[5.1]);
    }
}

/// A listed buff's ticks nudge: `dot` (1.5 s, a tick a second, a partial
/// last one) starts at 1.0 and ticks at 2.0 and 2.5. `e` from 2.05 is
/// cast at 2.1; from 2.15 the first check is too soon, and the partial
/// tick's is 2.6. Unlisted: 5.1.
#[test]
fn a_listed_dots_ticks_nudge() {
    let actions = format!(
        r#"{E}, "bite": {{ "cast_time": "0", "gcd": 0 }},
        "melee": {{ "cast_time": "0", "gcd": 0, "effects": [ {{ "apply_buff": "dot" }} ] }}"#
    );
    let extra = r#", "buffs": { "dot": { "duration": 1.5,
            "periodic": { "action": "bite", "period": 1, "partial": true } } },
        "swings": { "mh": { "action": "melee", "period": 100, "start": 1 } }"#;
    let listed = nudged(r#""ticks": ["dot"]"#);
    for mode in [EV, MC] {
        let at = |idle: &str, when: &str| {
            let rot = e_once(when);
            times(
                &starts(&def(idle, &actions, extra), &rot, mode, 0, 6.0),
                "e",
            )
        };
        close(&at(&listed, "time >= 2.05"), &[2.1]);
        close(&at(&listed, "time >= 2.15"), &[2.6]);
        close(&at(IDLE, "time >= 2.05"), &[5.1]);
    }
}

/// A bank's ticks and deposits nudge like any buff's: `bite` at 1.0 and
/// 2.25 deposits into `bleed` (3 s window, a tick a second from 1.0: 2.0,
/// 3.0, ...). Listed under `ticks`, `e` from 2.05 is cast at 2.1 and from
/// 2.3 at 3.1; under `buffs`, from 2.3 at 2.35, the second deposit's; one
/// deposit's window ends at 4.0, so from 3.5 at 4.1. A
/// removal nudges too: `cut` takes `omen` (from 1.0) at 2.5, and `e` from
/// 2.4 is cast at 2.6.
#[test]
fn a_banks_ticks_and_deposits_and_a_removal_nudge() {
    let actions = format!(
        r#"{E}, "bite": {{ "cast_time": "0", "gcd": 0, "damage": {{}} }},
        "grow": {{ "cast_time": "0", "gcd": 0, "effects": [ {{ "apply_buff": "omen" }} ] }},
        "cut": {{ "cast_time": "0", "gcd": 0, "effects": [ {{ "remove_buff": "omen" }} ] }}"#
    );
    let swing = |a: &str, at: f64| {
        format!(r#""{a}{at}": {{ "action": "{a}", "period": 100, "start": {at} }}"#)
    };
    let extra = |swings: &[String]| {
        format!(
            r#", "buffs": {{ "omen": {{ "duration": 9 }}, "bleed": {{ "duration": 3,
                "bank": {{ "objective": "hit", "period": 1 }} }} }},
            "swings": {{ {} }}"#,
            swings.join(", ")
        )
    };
    let bank = extra(&[swing("bite", 1.0), swing("bite", 2.25)]);
    let cut = extra(&[swing("grow", 1.0), swing("cut", 2.5)]);
    // Expected value refuses a bank.
    let at = |nudges: &str, when: &str, extra: &str| {
        let d = def(&nudged(nudges), &actions, extra);
        times(&starts(&d, &e_once(when), MC, 0, 6.0), "e")
    };
    let ticks = r#""ticks": ["bleed"]"#;
    close(&at(ticks, "time >= 2.05", &bank), &[2.1]);
    close(&at(ticks, "time >= 2.3", &bank), &[3.1]);
    close(&at(r#""buffs": ["bleed"]"#, "time >= 2.3", &bank), &[2.35]);
    let one = extra(&[swing("bite", 1.0)]);
    close(&at(r#""buffs": ["bleed"]"#, "time >= 3.5", &one), &[4.1]);
    close(&at(r#""buffs": ["omen"]"#, "time >= 2.4", &cut), &[2.6]);
}

/// A listed amount's crossing nudges: 10, 20 and 30 energy come at 1, 2
/// and 3 s, so `e` from 2.5 is cast at 3.1. Each check starts a fresh
/// wait, which looks for the next amount above its own energy (21 at
/// 2.1: 30). Amounts past the last leave the wait to `strike`'s own cost:
/// `e` from 3.5 at 5.1, as with none listed. One past that cost (60)
/// delays nothing: 5.1 too.
#[test]
fn a_listed_amounts_crossing_nudges() {
    let listed = nudged(r#""thresholds": { "energy": [30, 10, 20] }"#);
    for mode in [EV, MC] {
        let at = |idle: &str, when: &str| {
            times(&starts(&def(idle, E, ""), &e_once(when), mode, 0, 6.0), "e")
        };
        close(&at(&listed, "time >= 2.5"), &[3.1]);
        close(&at(&listed, "time >= 3.5"), &[5.1]);
        close(&at(IDLE, "time >= 2.5"), &[5.1]);
        let past = nudged(r#""thresholds": { "energy": [60] }"#);
        close(&at(&past, "time >= 2.5"), &[5.1]);
    }
}

/// A nudge with a check on its way moves nothing: swings every 0.05 s
/// from 2.0 refresh `omen`, and the check stays 2.1 (moved by each, it
/// would come only after the last). Nor does one after the waited-for
/// cost is payable: from 4.95, the check of 5.0's energy is the one
/// armed at 4.95, 5.05; from 5.0, 5.1.
#[test]
fn one_check_at_a_time() {
    let actions = r#", "melee": { "cast_time": "0", "gcd": 0, "effects": [ { "apply_buff": "omen" } ] },
        "e": { "cast_time": "0", "damage": {} }"#;
    let extra = |start: f64| {
        format!(
            r#", "buffs": {{ "omen": {{ "duration": 9 }} }},
            "swings": {{ "mh": {{ "action": "melee", "period": 0.05, "start": {start} }} }}"#
        )
    };
    let listed = nudged(r#""buffs": ["omen"]"#);
    for mode in [EV, MC] {
        let d = def(&listed, actions, &extra(2.0));
        close(
            &times(&starts(&d, &e_once("time > 2"), mode, 0, 4.0), "e"),
            &[2.1],
        );
        for (from, at) in [(4.95, 5.05), (5.0, 5.1)] {
            let d = def(&listed, actions, &extra(from));
            close(&times(&starts(&d, STRIKE, mode, 0, 5.5), "strike"), &[at]);
        }
    }
}

/// A gain that pays the waited-for cost puts its check on its way too: a
/// swing at 2.0 grants 30 energy (50: the check is 2.1), and `omen` at
/// 2.05 does not put it off to 2.15.
#[test]
fn a_nudge_does_not_put_off_a_gains_check() {
    let actions = r#", "melee": { "cast_time": "0", "gcd": 0, "gain": { "energy": 30 } },
        "glow": { "cast_time": "0", "gcd": 0, "effects": [ { "apply_buff": "omen" } ] }"#;
    let extra = r#", "buffs": { "omen": { "duration": 9 } },
        "swings": { "mh": { "action": "melee", "period": 100, "start": 2 },
                    "oh": { "action": "glow", "period": 100, "start": 2.05 } }"#;
    for mode in [EV, MC] {
        let d = def(&nudged(r#""buffs": ["omen"]"#), actions, extra);
        close(&times(&starts(&d, STRIKE, mode, 0, 3.0), "strike"), &[2.1]);
    }
}

/// A watched run and an unwatched one are the same run: the nudges hang
/// on the state, not on the event sink.
#[test]
fn nudges_do_not_depend_on_the_event_sink() {
    let actions =
        r#", "melee": { "cast_time": "0", "gcd": 0, "effects": [ { "apply_buff": "omen" } ] }"#;
    let d = def(
        &nudged(r#""buffs": ["omen"]"#),
        actions,
        r#", "buffs": { "omen": { "duration": 1 } },
            "swings": { "mh": { "action": "melee", "period": 100, "start": 4.95 } }"#,
    );
    // 5.05 makes the fight's end at 5.07; 5.1 (no nudge) would not.
    let watched = starts(&d, STRIKE, EV, 0, 5.07);
    assert_eq!(times(&watched, "strike").len(), 1);
    let (plan, sp) = try_compile(&d, STRIKE).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5.07 } ] }"#).unwrap();
    let report = sim::run(&plan, &sp, &build, &scenario, EV).unwrap();
    assert!(
        (report.total.dps * 5.07 - 100.0).abs() < 1e-9,
        "{}",
        report.total.dps
    );
}

/// Each bad entry fails closed, naming it.
#[test]
fn bad_nudges_fail_closed() {
    for (nudges, want) in [
        (
            r#""thresholds": { "mana": [1] }"#,
            "`defaults.idle_wait.nudges.thresholds`: unknown resource `mana`",
        ),
        (
            r#""thresholds": { "energy": [0] }"#,
            "`defaults.idle_wait.nudges.thresholds`: `energy` amounts must be finite and > 0",
        ),
        (
            r#""ticks": ["rip"]"#,
            "`defaults.idle_wait.nudges.ticks`: unknown buff `rip`",
        ),
        (
            r#""buffs": ["rip"]"#,
            "`defaults.idle_wait.nudges.buffs`: unknown buff `rip`",
        ),
        (
            r#""ticks": ["omen"]"#,
            "`defaults.idle_wait.nudges.ticks`: buff `omen` has neither",
        ),
        (r#""tick": []"#, "unknown field `tick`"),
    ] {
        let d = def(
            &nudged(nudges),
            "",
            r#", "buffs": { "omen": { "duration": 1 } }"#,
        );
        let e = try_compile(&d, STRIKE).err().unwrap_or_default();
        assert!(e.contains(want), "{nudges}: got `{e}`");
    }
    let d = def(
        r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.1, "resources": ["charge"],
              "nudges": { "thresholds": { "energy": [10] } } }"#,
        "",
        "",
    );
    let e = try_compile(&d, STRIKE).err().unwrap_or_default();
    assert!(
        e.contains("`energy` is not in `defaults.idle_wait.resources`"),
        "{e}"
    );
}

/// Absent, nothing changes: every fixture above casts exactly where it
/// did before the block existed (the contrasts), and a block left out
/// serializes to nothing.
#[test]
fn absent_the_block_is_vacuous() {
    let simdef: SimDef = serde_json::from_str(&def("", "", "")).unwrap();
    assert!(simdef.defaults.idle_wait.is_none());
    let v = serde_json::to_value(&simdef.defaults).unwrap();
    assert!(v.get("idle_wait").is_none(), "{v}");
}

/// Monte Carlo draws `max(0, Normal(0.095, 0.01))` per cost-gated wait:
/// over 1000 iterations the first `strike`'s lag after 5.0 has mean
/// 0.095 and standard deviation 0.01, each to within 0.0015 (5 standard
/// errors and more), never negative; Expected draws nothing and uses
/// the mean. The same iteration draws the same lag.
#[test]
fn monte_carlo_samples_the_lag() {
    let d = def(
        r#", "idle_wait": { "poll": 0.1, "lag_mean": 0.095, "lag_stddev": 0.01 }"#,
        "",
        "",
    );
    let (plan, sp) = try_compile(&d, STRIKE).unwrap();
    let mc = sim::Mode::MonteCarlo {
        iterations: 1000,
        seed: 11,
    };
    let lags: Vec<f64> = (0..1000)
        .map(|i| times(&starts_of(&plan, &sp, mc, i, 6.0), "strike")[0] - 5.0)
        .collect();
    let n = lags.len() as f64;
    let mean = lags.iter().sum::<f64>() / n;
    let sd = (lags.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    assert!((mean - 0.095).abs() < 0.0015, "{mean}");
    assert!((sd - 0.01).abs() < 0.0015, "{sd}");
    assert!(lags.iter().all(|&x| x >= 0.0));
    assert_eq!(
        times(&starts_of(&plan, &sp, mc, 17, 6.0), "strike"),
        times(&starts_of(&plan, &sp, mc, 17, 6.0), "strike")
    );
    close(
        &times(&starts_of(&plan, &sp, EV, 0, 6.0), "strike"),
        &[5.095],
    );
}

/// Bad numbers and an unknown key fail closed, naming the field.
#[test]
fn bad_idle_waits_fail_closed() {
    for (block, want) in [
        (
            r#"{ "poll": 0, "lag_mean": 0.1 }"#,
            "`defaults.idle_wait.poll` must be a finite number > 0",
        ),
        (
            r#"{ "poll": 0.1, "lag_mean": -0.1 }"#,
            "`defaults.idle_wait.lag_mean` must be a finite number >= 0",
        ),
        (
            r#"{ "poll": 0.1, "lag_mean": 0.1, "lag_stddev": -1 }"#,
            "`defaults.idle_wait.lag_stddev` must be a finite number >= 0",
        ),
        (
            r#"{ "poll": 0.1, "lag_mean": 0.1, "lag": 1 }"#,
            "`defaults.idle_wait`",
        ),
        (
            r#"{ "poll": 0.1, "lag_mean": 0.1, "resources": ["mana"] }"#,
            "`defaults.idle_wait.resources`: unknown resource `mana`",
        ),
    ] {
        let err = try_compile(&def(&format!(r#", "idle_wait": {block}"#), "", ""), STRIKE)
            .err()
            .unwrap_or_else(|| panic!("{block} compiled"));
        assert!(err.contains(want), "{block}: {err}");
    }
}
