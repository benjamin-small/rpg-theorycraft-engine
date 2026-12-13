//! A paid periodic clock: `PeriodicDef::paid`. Each tick pays its
//! action's cost; a tick that cannot pay waits until regen covers it,
//! fires then, and the next tick is one `period` after that fire. A
//! pet on its own global cooldown that spends energy (SimulationCraft's
//! ghoul: one claw a second while it has 40 energy, else as soon as it
//! does). Every pin is hand-derived from the schedule in its comment,
//! with a contrast run (unpaid) that changes only the setting under
//! test.

use rtce::build::BuildState;
use rtce::gamedef::GameDef;
use rtce::plan;
use rtce::scenario::Scenario;
use rtce::sim::{self, SimEvent, SimEventKind};
use rtce::simdef::{Rotation, SimDef};

fn game() -> GameDef {
    serde_json::from_str(
        r#"{ "stats": ["dmg"], "conditions": [],
             "pipeline": [ { "name": "hit", "expr": "dmg" } ],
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

/// The times `claw` starts, and the energy each `Cost` change leaves,
/// in a `seconds` fight.
fn run(simdef: &str, rotation: &str, seconds: f64, mode: sim::Mode) -> (Vec<f64>, Vec<f64>) {
    let (plan, sp) = try_compile(simdef, rotation).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario = serde_json::from_str(&format!(
        r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
    ))
    .unwrap();
    let mut claws = Vec::new();
    let mut left = Vec::new();
    sim::run_with_events(
        &plan,
        &sp,
        &build,
        &scenario,
        mode,
        0,
        |e: SimEvent<'_>| match e.kind {
            SimEventKind::CastStarted { action: "claw", .. } => claws.push(e.time),
            SimEventKind::ResourceChanged {
                resource: "energy",
                change: sim::ResourceChange::Cost,
                amount,
                ..
            } => left.push((amount * 1e6).round() / 1e6),
            _ => {}
        },
    )
    .unwrap();
    (claws, left)
}

fn mc() -> sim::Mode {
    sim::Mode::MonteCarlo {
        iterations: 1,
        seed: 7,
    }
}

/// Energy (cap 100, `initial`, `regen`/s); `pet` (`duration`) ticks
/// `claw` (40 energy) every 1 s, its first tick 0.5 s in, `paid` as
/// given plus `extra` keys. `summon` (instant) applies it at 0; `dismiss`
/// (instant, ready at `dismiss_at`) removes it.
fn pet(paid: bool, initial: f64, regen: f64, extra: &str) -> String {
    format!(
        r#"{{ "resources": {{ "energy": {{ "max": "100", "regen_per_sec": "{regen}", "initial": "{initial}" }} }},
          "actions": {{
            "claw": {{ "cast_time": "0", "cost": {{ "energy": 40.0 }}, "damage": {{ "stats": {{}} }} }},
            "summon": {{ "cast_time": "0", "cooldown": 100.0, "effects": [ {{ "apply_buff": "pet" }} ] }} }},
          "buffs": {{
            "pet": {{ "duration": 1000.0,
                      "periodic": {{ "action": "claw", "period": "1", "first": 0.5, "paid": {paid}{extra} }} }} }},
          "damage_objective": "hit" }}"#
    )
}

const SUMMON: &str = r#"{ "rules": [ { "action": "summon" } ] }"#;

/// 100 energy at 10/s. 0.5: 100 → 60. 1.5: 70 → 30. 2.5: 40 → 0.
/// 3.5: 10, short 30, so it waits 3 s: 6.5: 40 → 0. 7.5: 10, waits to
/// 10.5: 40 → 0. Contrast (unpaid): every second from 0.5, nothing
/// spent.
#[test]
fn a_tick_that_cannot_pay_waits_and_the_clock_restarts_from_it() {
    let (claws, left) = run(&pet(true, 100.0, 10.0, ""), SUMMON, 12.0, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5, 6.5, 10.5]);
    assert_eq!(left, [60.0, 30.0, 0.0, 0.0, 0.0]);
    let (claws, left) = run(&pet(false, 100.0, 10.0, ""), SUMMON, 12.0, mc());
    assert_eq!(claws.len(), 12);
    assert!(left.is_empty());
}

/// Off the grid, 100 energy at 16/s. 0.5: 100 → 60. 1.5: 76 → 36.
/// 2.5: 52 → 12. 3.5: 28, short 12: 4.25: 40 → 0. 5.25: 16, short 24:
/// 6.75 → 0. 7.75: 16: 9.25 → 0. 10.25: 16: 11.75 → 0. Checking again
/// only on the 1 s grid would claw at 4.5 instead.
#[test]
fn a_waiting_tick_fires_the_moment_it_can_pay() {
    let (claws, left) = run(&pet(true, 100.0, 16.0, ""), SUMMON, 12.0, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5, 4.25, 6.75, 9.25, 11.75]);
    assert_eq!(left, [60.0, 36.0, 12.0, 0.0, 0.0, 0.0, 0.0]);
}

/// Fast regen (50/s) never waits: 0.5: 100 → 60, 1.5: 100 (capped) →
/// 60, ... one a second, as unpaid.
#[test]
fn a_tick_that_can_pay_keeps_its_period() {
    let (claws, left) = run(&pet(true, 100.0, 50.0, ""), SUMMON, 4.0, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5, 3.5]);
    assert_eq!(left, [60.0, 60.0, 60.0, 60.0]);
}

/// No regen and 50 energy: 0.5: 50 → 10. 1.5 and 2.5 can never pay, so
/// each is skipped and the clock tries again a period on. `fill` (a 3 s
/// cast from 0) gives 40 at 3: 3.5: 50 → 10. No error.
#[test]
fn a_tick_that_can_never_pay_tries_again_a_period_on() {
    let def = pet(true, 50.0, 0.0, "").replace(
        r#""summon": {"#,
        r#""fill": { "cast_time": "3", "cooldown": 100.0, "gain": { "energy": 40.0 } },
            "summon": {"#,
    );
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;
    let (claws, left) = run(&def, rot, 10.0, mc());
    assert_eq!(claws, [0.5, 3.5]);
    assert_eq!(left, [10.0, 10.0]);
}

/// Expected mode walks the same schedule.
#[test]
fn expected_mode_waits_the_same() {
    let (claws, _) = run(
        &pet(true, 100.0, 10.0, ""),
        SUMMON,
        12.0,
        sim::Mode::Expected,
    );
    assert_eq!(claws, [0.5, 1.5, 2.5, 6.5, 10.5]);
}

/// The pet leaves at 5 (duration 5) while its 3.5 tick waits for 6.5:
/// the waiting tick finds its clock gone and does nothing.
#[test]
fn a_waiting_tick_dies_with_its_clock() {
    let def = pet(true, 100.0, 10.0, "").replace(r#""duration": 1000.0"#, r#""duration": 5.0"#);
    let (claws, _) = run(&def, SUMMON, 12.0, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5]);
}

/// `paid` refuses what it can't mean, naming the buff.
#[test]
fn paid_fails_closed_where_it_has_no_meaning() {
    let free = pet(true, 100.0, 10.0, "").replace(r#""cost": { "energy": 40.0 }, "#, "");
    let e = try_compile(&free, SUMMON).unwrap_err();
    assert!(
        e.contains("`pet`") && e.contains("paid") && e.contains("cost"),
        "{e}"
    );
    let partial = pet(true, 100.0, 10.0, r#", "partial": true"#);
    let e = try_compile(&partial, SUMMON).unwrap_err();
    assert!(
        e.contains("`pet`") && e.contains("paid") && e.contains("partial"),
        "{e}"
    );
    let per = pet(true, 100.0, 10.0, r#", "per_instance": true"#).replace(
        r#""duration": 1000.0"#,
        r#""duration": 1000.0, "on_reapply": "add_independent", "max_stacks": 3"#,
    );
    let e = try_compile(&per, SUMMON).unwrap_err();
    assert!(
        e.contains("`pet`") && e.contains("paid") && e.contains("per_instance"),
        "{e}"
    );
}

/// A paid tick that empties a pool ends that pool's `ends_when_empty`
/// buffs, as a cast's cost does. `fury` (on `energy`) goes up with the
/// pet; 100 energy at 10/s: the 2.5 claw leaves 0, so `fury` is removed
/// at 2.5. Without it, `fury` lasts to the horizon.
#[test]
fn a_paid_tick_that_empties_a_pool_ends_its_buffs() {
    let def = pet(true, 100.0, 10.0, "")
        .replace(
            r#""effects": [ { "apply_buff": "pet" } ]"#,
            r#""effects": [ { "apply_buff": "pet" }, { "apply_buff": "fury" } ]"#,
        )
        .replace(
            r#""buffs": {"#,
            r#""buffs": { "fury": { "duration": 1000.0, "ends_when_empty": "energy" },"#,
        );
    let (plan, sp) = try_compile(&def, SUMMON).unwrap();
    let build: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
    let scenario: Scenario =
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5.0 } ] }"#).unwrap();
    let mut removed = Vec::new();
    sim::run_with_events(&plan, &sp, &build, &scenario, mc(), 0, |e: SimEvent<'_>| {
        if let SimEventKind::BuffChanged {
            buff: "fury",
            change: sim::BuffChange::Removed,
            ..
        } = e.kind
        {
            removed.push(e.time);
        }
    })
    .unwrap();
    assert_eq!(removed, [2.5]);
}

/// `paid_min: 70` (cost 40), 100 energy at 10/s. 0.5: 100 → 60. 1.5:
/// 70 → 30. 2.5: 40, under 70: waits 3 s, 5.5: 70 → 30. 6.5: 40: 9.5 →
/// 30. Contrast (no `paid_min`): 0.5, 1.5, 2.5, 6.5, 10.5.
#[test]
fn paid_min_pools_before_it_pays() {
    let (claws, left) = run(
        &pet(true, 100.0, 10.0, r#", "paid_min": "70""#),
        SUMMON,
        12.0,
        mc(),
    );
    assert_eq!(claws, [0.5, 1.5, 5.5, 9.5]);
    assert_eq!(left, [60.0, 30.0, 30.0, 30.0]);
}

/// The threshold is an expression read at each check: `paid_min` 70
/// while `frenzy` is down, 40 under it. `fill` (a 3 s cast) applies
/// `frenzy` (to the end) and gives nothing: the tick waiting at 2.5 for
/// 70 (due 5.5) keeps waiting (a buff is no gain), checks at 5.5 against
/// 40 and pays. Then 6.5: 40 → 0. 7.5: 10: 10.5.
#[test]
fn paid_min_is_read_at_each_check() {
    let def = pet(true, 100.0, 10.0, r#", "paid_min": "70 - 30 * buff.frenzy""#)
        .replace(
            r#""summon": {"#,
            r#""fill": { "cast_time": "3", "cooldown": 100.0, "effects": [ { "apply_buff": "frenzy" } ] },
            "summon": {"#,
        )
        .replace(r#""buffs": {"#, r#""buffs": { "frenzy": { "duration": 1000.0 },"#);
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;
    let (claws, _) = run(&def, rot, 12.0, mc());
    assert_eq!(claws, [0.5, 1.5, 5.5, 6.5, 10.5]);
}

/// A gain to the paid resource re-checks a waiting tick at once.
/// `paid_min` 70 at 10/s: the 2.5 tick waits for 5.5 (40 energy). `fill`
/// (a 3 s cast) gives 60 at 3: 45 + 60, capped 100, so it claws at 3:
/// → 60. 4: 70 → 30. 5: 40: waits to 8: → 30. Without the re-check:
/// 5.5, 6.5, then 7.5 waits to 10.5.
#[test]
fn a_gain_wakes_a_waiting_tick() {
    let def = pet(true, 100.0, 10.0, r#", "paid_min": "70""#).replace(
        r#""summon": {"#,
        r#""fill": { "cast_time": "3", "cooldown": 100.0, "gain": { "energy": 60.0 } },
            "summon": {"#,
    );
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;
    let (claws, left) = run(&def, rot, 9.0, mc());
    assert_eq!(claws, [0.5, 1.5, 3.0, 4.0, 8.0]);
    assert_eq!(left, [60.0, 30.0, 60.0, 30.0, 30.0]);
}

/// `paid_min` refuses what it can't mean, naming the buff.
#[test]
fn paid_min_fails_closed_where_it_has_no_meaning() {
    let unpaid = pet(false, 100.0, 10.0, r#", "paid_min": "70""#);
    let e = try_compile(&unpaid, SUMMON).unwrap_err();
    assert!(
        e.contains("`pet`") && e.contains("paid_min") && e.contains("paid"),
        "{e}"
    );
    let two = pet(true, 100.0, 10.0, r#", "paid_min": "70""#)
        .replace(
            r#""cost": { "energy": 40.0 }"#,
            r#""cost": { "energy": 40.0, "rage": 1.0 }"#,
        )
        .replace(
            r#""resources": {"#,
            r#""resources": { "rage": { "max": "100", "regen_per_sec": "1" },"#,
        );
    let e = try_compile(&two, SUMMON).unwrap_err();
    assert!(
        e.contains("`pet`") && e.contains("paid_min") && e.contains("one resource"),
        "{e}"
    );
}

/// A `paid_min` under the cost changes nothing: the tick still needs its
/// 40 (0.5, 1.5, 2.5, 6.5, 10.5, as without it).
#[test]
fn paid_min_under_the_cost_is_the_cost() {
    let (claws, _) = run(
        &pet(true, 100.0, 10.0, r#", "paid_min": "10""#),
        SUMMON,
        12.0,
        mc(),
    );
    assert_eq!(claws, [0.5, 1.5, 2.5, 6.5, 10.5]);
}

/// The tick a gain woke early replaces the one that was waiting. Period
/// 2, `paid_min` 70, 10/s: 0.5: 100 → 60. 2.5: 80 → 40. 4.5: 60, waits
/// for 5.5. `fill` (a 5 s cast) gives 60 at 5: 65 + 60, capped 100: claws
/// at 5 → 60, next 7: 80 → 40. The old 5.5 tick does nothing (else it
/// would wait to 6 and claw there too).
#[test]
fn a_woken_tick_replaces_the_waiting_one() {
    let def = pet(true, 100.0, 10.0, r#", "paid_min": "70""#)
        .replace(r#""period": "1""#, r#""period": "2""#)
        .replace(
            r#""summon": {"#,
            r#""fill": { "cast_time": "5", "cooldown": 100.0, "gain": { "energy": 60.0 } },
            "summon": {"#,
        );
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;
    let (claws, left) = run(&def, rot, 8.0, mc());
    assert_eq!(claws, [0.5, 2.5, 5.0, 7.0]);
    assert_eq!(left, [60.0, 40.0, 60.0, 40.0]);
}

/// A wait that rounds to now is no wait: at 4.0001/s the energy due at a
/// waiting tick's time can land a hair under `paid_min`, and the tick
/// must pay then, not re-check at the same instant forever. Every claw
/// after the first two leaves the pool at `paid_min - cost` (30), give
/// or take that rounding.
#[test]
fn a_wait_that_rounds_to_now_pays() {
    let def = pet(true, 100.0, 4.0001, r#", "paid_min": "70""#);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run(&def, SUMMON, 60.0, mc()));
    });
    let (claws, left) = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the fight ends");
    // 0.5 and 1.5 from the full pool, then one per 40 / 4.0001 s.
    assert_eq!(claws.len(), 2 + ((60.0 - 1.5) * 4.0001 / 40.0) as usize);
    assert!(
        left[2..].iter().all(|l| (l - 30.0).abs() < 1e-6),
        "{left:?}"
    );
}

/// A gain wakes only a `paid_min` tick: without one, the wait stays on
/// regen. 100 energy at 10/s; 0.5, 1.5, 2.5 pay; 3.5 has 10, waits to
/// 6.5. `fill` (a 4 s cast) gives 60 at 4: 75, and the claw still waits
/// for 6.5 (100 → 60); 7.5: 70 → 30. A wake would claw at 4.
#[test]
fn a_gain_wakes_only_a_pooling_tick() {
    let def = pet(true, 100.0, 10.0, "").replace(
        r#""summon": {"#,
        r#""fill": { "cast_time": "4", "cooldown": 100.0, "gain": { "energy": 60.0 } },
            "summon": {"#,
    );
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;
    let (claws, left) = run(&def, rot, 8.0, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5, 6.5, 7.5]);
    assert_eq!(left, [60.0, 30.0, 0.0, 60.0, 30.0]);
}

/// A gain of nothing wakes nothing, even when the same action lowers the
/// threshold: as `paid_min_is_read_at_each_check`, with `fill` also
/// gaining 0 energy. The tick waiting at 2.5 for 70 still checks at 5.5
/// (against 40); a wake would claw at 3.
#[test]
fn a_gain_of_nothing_wakes_nothing() {
    let def = pet(
        true,
        100.0,
        10.0,
        r#", "paid_min": "70 - 30 * buff.frenzy""#,
    )
    .replace(
        r#""summon": {"#,
        r#""fill": { "cast_time": "3", "cooldown": 100.0, "gain": { "energy": "0 * 1" },
                         "effects": [ { "apply_buff": "frenzy" } ] },
            "summon": {"#,
    )
    .replace(
        r#""buffs": {"#,
        r#""buffs": { "frenzy": { "duration": 1000.0 },"#,
    );
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;
    let (claws, _) = run(&def, rot, 12.0, mc());
    assert_eq!(claws, [0.5, 1.5, 5.5, 6.5, 10.5]);
}

/// A wait dies with its pet: a gain after a re-summon leaves the new
/// pet's first tick alone. `paid_min` 70; the pet lasts 2.8 s. 0.5: 100
/// → 60. 1.5: 70 → 30. 2.5: 40, waits; the pet ends at 2.8. `resummon`
/// (a 2.9 s cast) brings it back at 2.9: first tick 3.4. `fill` (0.2 s)
/// gives 30 at 3.1: 76. 3.4: 79 → 39. 4.4: 49, waits for 6.5, but the
/// pet ends at 5.7. Waking the dead wait would claw at 3.1.
#[test]
fn a_wait_dies_with_its_pet() {
    let def = pet(true, 100.0, 10.0, r#", "paid_min": "70""#)
        .replace(r#""pet": { "duration": 1000.0"#, r#""pet": { "duration": 2.8"#)
        .replace(
            r#""summon": {"#,
            r#""resummon": { "cast_time": "2.9", "cooldown": 100.0, "effects": [ { "apply_buff": "pet" } ] },
            "fill": { "cast_time": "0.2", "cooldown": 100.0, "gain": { "energy": 30.0 } },
            "summon": {"#,
        );
    let rot = r#"{ "rules": [ { "action": "summon" }, { "action": "resummon" }, { "action": "fill" } ] }"#;
    let (claws, left) = run(&def, rot, 7.0, mc());
    let claws: Vec<f64> = claws.iter().map(|t| (t * 1e9).round() / 1e9).collect();
    assert_eq!(claws, [0.5, 1.5, 3.4]);
    assert_eq!(left, [60.0, 30.0, 39.0]);
}

/// `surge` doubles regen (10/s → 20/s); `fill` (a `cast`-second cast)
/// applies it.
fn surging(paid_min: &str, cast: &str) -> String {
    pet(true, 100.0, 10.0, paid_min)
        .replace(r#""regen_per_sec": "10""#, r#""regen_per_sec": "10 + 10 * buff.surge""#)
        .replace(
            r#""summon": {"#,
            &format!(
                r#""fill": {{ "cast_time": "{cast}", "cooldown": 100.0, "effects": [ {{ "apply_buff": "surge" }} ] }},
            "summon": {{"#
            ),
        )
        .replace(r#""buffs": {"#, r#""buffs": { "surge": { "duration": 1000.0 },"#)
}

const SUMMON_FILL: &str = r#"{ "rules": [ { "action": "summon" }, { "action": "fill" } ] }"#;

/// A wait re-checks when regen changes. 100 energy at 10/s; 0.5, 1.5,
/// 2.5 pay; 3.5 has 10, due 6.5. `surge` at 4: 15 at 20/s, so 5.25 → 0.
/// 6.25: 20, 7.25 → 0. Keeping the old wait would claw at 6.5.
#[test]
fn a_wait_rechecks_when_regen_changes() {
    let (claws, left) = run(&surging("", "4"), SUMMON_FILL, 8.0, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5, 5.25, 7.25]);
    assert_eq!(left, [60.0, 30.0, 0.0, 0.0, 0.0]);
}

/// So does a pooling wait. `paid_min` 70: 2.5 has 40, due 5.5. `surge`
/// at 3: 45 at 20/s, so 4.25 → 30. 5.25: 50, 6.25 → 30. 7.25: 50,
/// 8.25 → 30. Keeping the old wait would claw at 5.5.
#[test]
fn a_pooling_wait_rechecks_when_regen_changes() {
    let (claws, left) = run(
        &surging(r#", "paid_min": "70""#, "3"),
        SUMMON_FILL,
        9.0,
        mc(),
    );
    assert_eq!(claws, [0.5, 1.5, 4.25, 6.25, 8.25]);
    assert_eq!(left, [60.0, 30.0, 30.0, 30.0, 30.0]);
}

/// A cost comes off the pool as capped. `shrink` (from `fill`, a 4 s
/// cast) cuts the cap to 50 and `paid_min` to 40. 0.5: 100 → 60. 1.5:
/// 70 → 30. 2.5: 40, waits for 70. At 4 the pool holds 55, capped to
/// 50: the wait wakes and pays 50 → 10. 5: 20, 7: 40 → 0. Paying from
/// the stored 55 would leave 15, and claw again at 6.5.
#[test]
fn a_cost_comes_off_the_capped_pool() {
    let def = pet(true, 100.0, 10.0, r#", "paid_min": "70 - 30 * buff.shrink""#)
        .replace(r#""max": "100""#, r#""max": "100 - 50 * buff.shrink""#)
        .replace(
            r#""summon": {"#,
            r#""fill": { "cast_time": "4", "cooldown": 100.0, "effects": [ { "apply_buff": "shrink" } ] },
            "summon": {"#,
        )
        .replace(r#""buffs": {"#, r#""buffs": { "shrink": { "duration": 1000.0 },"#);
    let (claws, left) = run(&def, SUMMON_FILL, 8.0, mc());
    assert_eq!(claws, [0.5, 1.5, 4.0, 7.0]);
    assert_eq!(left, [60.0, 30.0, 10.0, 0.0]);
}

/// A wait that regen stops still wakes when regen resumes. 100 energy at
/// 10/s; 0.5, 1.5, 2.5 pay; 3.5 has 10, due 6.5. `stall` (from `fill`,
/// a 6.25 s cast) stops regen at 6.25 for 0.125 s with 37.5: never
/// payable, so the retry is a period on (7.25). Regen resumes at 6.375:
/// 40 at 6.625 → 0. Not waking it would claw at 7.25.
#[test]
fn a_wait_regen_stops_wakes_when_it_resumes() {
    let def = pet(true, 100.0, 10.0, "")
        .replace(r#""regen_per_sec": "10""#, r#""regen_per_sec": "10 * (1 - buff.stall)""#)
        .replace(
            r#""summon": {"#,
            r#""fill": { "cast_time": "6.25", "cooldown": 100.0, "effects": [ { "apply_buff": "stall" } ] },
            "summon": {"#,
        )
        .replace(r#""buffs": {"#, r#""buffs": { "stall": { "duration": 0.125 },"#);
    let (claws, _) = run(&def, SUMMON_FILL, 7.5, mc());
    assert_eq!(claws, [0.5, 1.5, 2.5, 6.625]);
}

/// A tick already due keeps its place among this instant's events. Two
/// paid clocks share the pool: `pet` claws (40) from 0.5, `pet2` bites
/// (10) from 5.5. 0.5, 1.5, 2.5 claw (→ 0); 3.5 has 10, due 6.5. 5.5
/// bites 30 → 20, next 6.5, queued after the claw. `fill` (a 6.5 s
/// cast) lands at 6.5 first: +20 and `surge` (a regen change). The claw,
/// due now, goes first: 50 → 10; then the bite: 10 → 0. Re-queuing it
/// would let the bite go first (50 → 40) and the claw after (→ 0).
#[test]
fn a_due_tick_keeps_its_place() {
    let def = surging("", "6.5")
        .replace(
            r#""effects": [ { "apply_buff": "surge" } ] },"#,
            r#""gain": { "energy": 20.0 }, "effects": [ { "apply_buff": "surge" } ] },
            "bite": { "cast_time": "0", "cost": { "energy": 10.0 }, "damage": { "stats": {} } },"#,
        )
        .replace(
            r#""effects": [ { "apply_buff": "pet" } ]"#,
            r#""effects": [ { "apply_buff": "pet" }, { "apply_buff": "pet2" } ]"#,
        )
        .replace(
            r#""buffs": {"#,
            r#""buffs": { "pet2": { "duration": 1000.0,
                "periodic": { "action": "bite", "period": "1", "first": 5.5, "paid": true } },"#,
        );
    let (_, left) = run(&def, SUMMON_FILL, 6.6, mc());
    assert_eq!(left, [60.0, 30.0, 0.0, 20.0, 10.0, 0.0]);
}
