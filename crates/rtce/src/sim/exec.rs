//! The timeline executor: a discrete-event stepper over a compiled
//! [`SimPlan`], producing a [`SimReport`] of COMPUTED uptimes/dps in place
//! of `Scenario`'s asserted ones (see the P6 design spec's "Executor —
//! one stepper, one substitution point" and "Scenarios — same schema,
//! Level-2 reading" sections). One decision loop drives
//! everything: walk the rotation's rules, begin the first eligible cast,
//! and let time advance to whatever happens next — [`Mode::Expected`] and
//! [`Mode::MonteCarlo`] share this ENTIRE loop (rotation logic is never
//! randomized; only damage/proc OUTCOMES differ by mode — see [`Sim::rng`]'s
//! doc comment and the "Procs and Monte Carlo (P6d)" section below).
//!
//! # Effective build fold
//!
//! At any instant the sim evaluates the underlying [`Plan`] against an
//! EFFECTIVE view, refolded only when it actually changes (buff applied/
//! expired, phase boundary crossed) — never per cast:
//! - stats: the base [`BuildState`]'s own, plus the current phase's stat
//!   overrides (buffs never override raw stats, only buckets/conditions).
//! - bucket contributions: the base build's own, plus every currently
//!   active buff's `contributions`.
//! - conditions: the current phase's static uptimes, with any ACTIVE
//!   buff's `conditions` entries WINNING over them (spec precedence rule)
//!   — `condition_value` is the one place this precedence is decided.
//!
//! A per-cast damage evaluation additionally overlays the casting action's
//! own `damage.stats` onto the effective stats (a THIRD, per-cast-only
//! layer that never touches the cached effective view) — `hits_per_use`
//! is read out of that map directly rather than fed to the [`Plan`] (see
//! [`crate::simdef::ActionDamage`] docs).
//!
//! # The sim's own slot array
//!
//! Sim expressions (`cast_time`, rule `when`, proc `chance`, resource
//! `max`/`regen_per_sec`) are compiled against the extended symbol space
//! documented on [`super`] — a flat `[Plan's own slots | sim slots]`
//! array of width [`SimPlan::slot_width`]. This module keeps ONE such
//! array (in [`SimScratch`]) and refreshes it in two tiers: the STAT/
//! CONDITION prefix only on an effective-build change (via
//! [`Plan::write_stat_condition_slots`]), the time-varying tail (`time`,
//! resource amounts, `cooldown.*`, `buff.*`, `buff_remaining.*`,
//! `casts.*`, `stacks.*`, the in-cast words, and `react.*` for the
//! buffs a rule reads it of) right before every expression evaluation.
//!
//! # Reaction time (`react.<buff>`)
//!
//! A buff some `react.<buff>` reads carries a [`ReactRt`]: every stack
//! GAIN ([`Sim::apply_buff_for`] is the only place a count rises) starts
//! or restarts a reaction ([`Sim::react_gain`]) and pushes an
//! [`Event::ReactWake`] at its end; the slot reads
//! [`Sim::perceived_stacks`]. Monte Carlo draws the delay from the buff's
//! own split stream, EV uses `mean + tail` — the semantics are on
//! [`crate::simdef::ReactionDef`]. A proc firing whose
//! [`crate::simdef::ProcDef::seen`] holds ([`Sim::proc_seen`]) passes
//! `seen` down ([`Sim::run_proc_effects`] → [`Sim::apply_buff`] →
//! [`Sim::react_gain`]): its gains are perceived at once, drawing
//! nothing.
//!
//! # Expression-valued fields and their evaluation instants (P7b)
//!
//! Five config fields accept a literal OR an expression
//! ([`crate::simdef::NumOrExpr`]); a literal is pre-baked into a constant
//! at compile time, so a 0.2.0 config's numbers reach this executor as the
//! identical `f64` they always did. An EXPRESSION is re-evaluated at a
//! fixed instant in this loop's control flow, against the sim slot array
//! as of that instant, and validated fail-closed there (see
//! [`eval_field`]):
//!
//! | Field | Instant | Where |
//! |---|---|---|
//! | `BuffDef::duration` | at application, SNAPSHOTTED onto that window | [`Sim::apply_buff`] |
//! | `ActionDef::cooldown` | at cast start, before the cost is deducted | [`Sim::begin_cast`] |
//! | `ActionDef::cost` values | at cast start — and at every decision that CHECKS affordability | [`Sim::begin_cast`], [`Sim::afford`] |
//! | `ActionDef::gain` values | at cast complete | [`Sim::apply_gain`] |
//! | `ActionDamage::stats` values | at the action's MEASURED instant (cast complete by default; cast start under `measure: "cast_start"` — P8c), ONCE per cast | [`Sim::capture_world`] |
//!
//! Two consequences worth stating outright:
//!
//! - A cost expression is RE-CHECKED, never PREDICTED. The
//!   resource-starvation wake time [`Sim::afford`] solves for is
//!   the earliest instant linear regen affords the cost AS EVALUATED AT
//!   THAT DECISION; if the expression's value has changed by the time the
//!   wake fires, the wake just re-decides at the new value (possibly
//!   scheduling another wake). No event scheduling changed for this: a
//!   `Wake` was always a "re-run the decision here" marker with no state
//!   of its own, and it still is. Cooldown-ready wake times likewise stay
//!   precomputable, because `cooldown_ready_at` is a concrete instant
//!   fixed when the cast STARTS, not a formula re-read later.
//! - A buff's duration is snapshotted onto the window it starts: a stat or
//!   phase change afterwards never retroactively moves an expiry already
//!   on the heap. (This is also what makes P7c's snapshot DoTs coherent.)
//!
//! # The buff instance runtime (P7c)
//!
//! Every buff is an INSTANCE LIST ([`BuffRt`]), collapsed per mechanic by
//! its [`crate::simdef::ReapplyPolicy`]; a binary buff is the degenerate
//! one-instance `refresh` case and takes the same path it always did. The
//! count drives three things and deliberately not a fourth: bucket
//! contributions fold with their VALUE × the count, a LIVE
//! `tick_objective` ticks at rate × the count, and `stacks.<buff>` reads
//! the count — while `conditions` stay at their full configured value for
//! as long as ANY instance is live (a condition is an uptime fraction, not
//! a quantity, so scaling it by a stack count has no meaning).
//!
//! A SNAPSHOT `tick_objective` (P7c-T2) is the exception to the first
//! rule: each instance CAPTURES the objective's value at its own
//! application into [`BuffInstance::snapshot_rate`] and ticks that
//! unchanged to expiry, so the buff's rate is the plain SUM over
//! instances — the count is inherent in it and is never multiplied in
//! again. Nothing re-reads the `Plan` for such a buff, which is precisely
//! what makes an instance immune to every later stat, phase and buff
//! change (PoE2 ailment semantics), and what gives
//! [`crate::simdef::ReapplyPolicy::Strongest`] a per-instance magnitude to
//! compare candidates by.
//!
//! Expiry keeps the generation self-cancel pattern, with one event per
//! BUFF rather than per instance. The invariant: **at most one non-stale
//! [`Event::BuffExpire`] is on the heap per buff, at `min(expire_at)`**.
//! Every APPLICATION bumps the generation, so whatever was pending
//! self-cancels; the expiry sweep REUSES the current generation for its
//! own reschedule, since a sweep that leaves instances behind is still
//! the same generation's business. The handler drops every instance whose
//! window closed at `now` (`retain(expire_at > now)`, so a reschedule can
//! never land at or before `now`) and reschedules at the new earliest if
//! any survive — see [`Sim::handle_buff_expire`].
//!
//! The effective-fold transaction (flush the integrators → mutate →
//! refold) runs when the COUNT moves, and — for a snapshot
//! `tick_objective` only — also when the instance SET moves under a
//! standing count, since that moves the summed rate: a `refresh`
//! re-capture, an `add_independent` eviction at the cap, a `strongest`
//! replacement. A reapplication that changes neither — a live buff's
//! `refresh`, or any `add_refresh_all` already at `max_stacks` — moves
//! only expiries, and every remaining fold input is count-driven, so it
//! skips the transaction entirely (the 0.2.0 path, byte for byte). ONE
//! caveat, inherited unchanged from 0.2.0's refresh path rather than
//! introduced here: `resource_max`/
//! `resource_regen` are CACHED at fold points, so a resource whose
//! `max`/`regen_per_sec` expression names `buff_remaining.<b>` keeps the
//! pre-reapplication value until the next real fold. (The same already
//! holds for such an expression naming `time`, which no fold point
//! tracks either.) Deliberately unpinned: no fixture writes that config,
//! and pinning it would pin the staleness rather than fix it.
//!
//! # Action-scoped effects (P7d)
//!
//! Two config fields make an effect belong to ONE action instead of to
//! the whole timeline, and together they retire the `icd == cooldown`
//! trick a 0.2.0 config needed for either:
//!
//! - [`crate::simdef::ActionDef::effects`] (or its 0.x `apply_buff`
//!   sugar) — buffs the action itself applies at cast complete
//!   ([`Sim::apply_action_buffs`]), one application per list entry, each
//!   routed through the buff's own [`crate::simdef::ReapplyPolicy`]
//!   exactly like a proc application.
//! - [`crate::simdef::ProcDef::actions`] — a trigger filter
//!   ([`Sim::proc_considers`]); `None` is every action, the 0.2.0
//!   behavior.
//!
//! The resulting intra-instant order at cast complete is OBSERVABLE, and
//! therefore fixed. It is stated once, canonically, in [`super`]'s
//! "cast-complete order" section — with the diagram, which belongs in
//! PUBLIC docs since `mod exec` is private and never renders.
//! [`Sim::complete_cast`] and [`Sim::free_cast`] are its two
//! implementations, and [`Sim::apply_action_buffs`] documents the one
//! measured world ([`WorldSnapshot`], P8c) its snapshot half reads.
//! Deliberately not restated here: six near-copies of this paragraph is
//! how its wording drifted the first time.
//!
//! # Event queue and the spec's named event kinds
//!
//! The design spec names six event kinds (`CastComplete`, `BuffExpire`,
//! `CooldownReady`, `ProcIcdClear`, `PhaseBoundary`, `End`). This executor
//! realizes four of them as literal heap entries and folds the rest in:
//! - `CastComplete`, `BuffExpire`, `PhaseBoundary` are real, since each
//!   carries state a re-decision needs to react to.
//! - `CooldownReady` and the resource-starvation "schedule a wake" case
//!   from the spec's decision-point bullet are UNIFIED into one generic
//!   `Wake` event: both are deterministic linear-time computations
//!   (`cooldown_ready_at`, or the earliest time linear regen affords a
//!   cost), and re-running the full priority-ordered decision at whichever
//!   is earliest reproduces both without two near-identical variants.
//! - `ProcIcdClear` needs no event at all: an ICD is a passive gate
//!   checked only when a trigger fires, never something a rule waits on.
//! - `End` needs no event either: the run loop's own termination check
//!   (`heap top time > duration`, or heap empty) reaches `duration`
//!   exactly and DRAINS that instant, INCLUDING a cast that completes AT
//!   the boundary (needed for the keystone cross-check — a cast starting
//!   at `duration − cast_time` must still count) even when a `BuffExpire`
//!   shares the instant with it. See [`Sim::run_loop`]'s "horizon rule"
//!   for the full statement, and [`super`]'s "fight horizon" section for
//!   the config author's version. Scheduling a sentinel `End` entry would
//!   have to out-rank same-instant real events via a second ordering key
//!   ON TOP OF `seq`, which the spec's own "seq tiebreaker" wording does
//!   not ask for — the duration check gets the identical result with one
//!   fewer moving part. (P8d later DID build that second key —
//!   [`QueueItem`]'s `rank`, driving
//!   [`crate::simdef::SimDefaults::event_order`] — but it exists to let
//!   CONFIG reorder real coincident events, and is a constant under the
//!   default; `End` stays folded into the duration check, which needs no
//!   queue entry at all.)
//!
//! # Procs and Monte Carlo (P6d, re-pinned P6 review/I1)
//!
//! [`Mode::Expected`] procs fire via the EV ACCUMULATOR method (see
//! [`Sim::roll_procs_ev`]'s doc comment for the full semantics — an ICD is
//! a HARD GATE, matching [`Mode::MonteCarlo`]'s: while a proc is on ICD, a
//! qualifying roll contributes NOTHING to the accumulator and no crossing
//! can occur, exactly the discarded mass MC's hard gate throws away; see
//! `ev_accumulator_icd_gate_discards_hits_during_icd_is_hand_worked` and
//! the ICD-bound convergence regression
//! `ev_procs_match_mc_in_icd_bound_regime_regression`) and `on_crit` procs
//! by weighting each hit's contribution by that hit's `"crit"` EVENT
//! probability rather than firing outright (see [`Plan::crit_chance`] and
//! `ev_on_crit_weights_by_crit_probability`) — the EV-consistent choice
//! that makes the accumulator's long-run fire rate agree with
//! `Mode::MonteCarlo`'s.
//!
//! Earlier (pre-review) revisions of this executor let accumulation
//! CONTINUE through an ICD and queued one deferred fire for a crossing that
//! happened mid-ICD — plausible-looking, but WRONG: it let the accumulator
//! keep banking qualifying-hit mass that MC's hard gate discards outright,
//! measurably inflating the EV fire rate in any ICD-BOUND regime (the
//! reviewer's probe: chance 0.3/hit, 1s cadence, icd 5.0, 200s — EV 40 vs
//! MC mean 27, +48%). The hard-gate semantics above are what actually makes
//! the two modes agree, in BOTH the open regime (icd short enough to never
//! bind) and the ICD-bound regime (icd long enough to routinely gate hits)
//! — see the regression test for the hand-worked trace.
//!
//! [`Mode::MonteCarlo`] procs instead ROLL exactly ([`Sim::roll_procs_mc`]:
//! `rng.next_f64() < chance`, ICD a hard gate, no accumulator — MC mode has
//! no analogue of the EV accumulator's carry-over by design), and
//! `on_crit` fires only on hits whose SAMPLED branch (via
//! [`Plan::evaluate_phase_sampled`]) actually rolled a crit (see
//! [`Sim::eval_action_damage_sampled`]) — exact, not probabilistic.
//!
//! How many rolls one damaging cast PRESENTS is config since P8e
//! ([`crate::simdef::ProcRolls`], resolved per proc): one per cast by
//! default (`hits_per_use`-blind — the long-standing behavior, RNG
//! stream byte-identical), or one per measured hit under `per_hit` —
//! the EV accumulator fed per hit / one Bernoulli draw per hit, chance
//! evaluated once per cast, the ICD hard-gating between fires even
//! mid-cast (the ICD-at-one-instant rule — see the two roll methods'
//! doc comments and [`ProcRolls`]'s own).
//!
//! `CompiledEffect::CastAction` (a proc casting a free action, [`Sim::free_cast`])
//! is scoped identically in both modes: gains, damage, and the action's
//! own `apply_buff` list (P7d — under THIS cast's overlay), but no cost,
//! no cooldown, and no further proc rolls (avoids reentrancy). Its damage
//! is ALWAYS the EV/branch-blended value (even under `Mode::MonteCarlo` —
//! a v1 scope limit stated on the PUBLIC [`Mode::MonteCarlo`] docs and on
//! `free_cast`'s own doc comment, not an oversight) — pinned end-to-end by
//! `proc_effect_cast_action_fires_a_free_instant_cast`.
//!
//! [`SimReport::distribution`] is `Mode::MonteCarlo`-only: `mean`/`std`
//! (population, not sample — every sample IS the reported population) and
//! `p10`/`p50`/`p90` (nearest-rank estimator) over the `iterations`
//! per-iteration `dps` values — see [`super::report::Distribution`]'s doc
//! comment. Every other `SimReport` field under `Mode::MonteCarlo` is the
//! POOLED ARITHMETIC MEAN of that field across iterations (u64 fields
//! rounded to the nearest whole count) — see [`run`]'s doc comment for why
//! "pooled means" is unambiguous here (duration is never sampled).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use super::compile::{CompiledEffect, CompiledReaction, CompiledValue, SimPlan};
use super::events::{BuffChange, ResourceChange, SimCrit, SimEvent, SimEventKind};
use super::expected::{q_of, CritModel, NoFire, RollLog};
use super::report::{
    ActionReport, BuffReport, Distribution, PhaseReport, ResourceReport, SimReport, Totals,
};
use crate::build::BuildState;
use crate::plan::{EvalScratch, Plan, PlanError};
use crate::rng::{mix_seed, Pcg32};
use crate::scenario::{Phase, Scenario};
use crate::simdef::{EvUptime, EventOrder, Measure, ProcRolls, ReactGains, ReapplyPolicy, Trigger};

/// Execution fidelity for [`run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Deterministic branch-blended timeline: `Plan::evaluate`'s own
    /// engine driven once per cast/tick, procs via the EV accumulator
    /// method (see module docs).
    Expected,
    /// `iterations` full independent timeline runs, each seeded off
    /// `seed` (see `mix_seed`'s doc comment for the derivation): procs
    /// ROLL exactly (`rng.next_f64() < chance`, ICD a hard gate, no
    /// accumulator) and a normal cast's damage/crits are SAMPLED rather
    /// than branch-blended. The resulting [`SimReport`] carries the POOLED
    /// MEAN of every per-iteration report field (see [`run`]'s docs) plus
    /// a [`Distribution`] over the `iterations` per-iteration `dps`
    /// values.
    ///
    /// **Two things are deliberately NOT sampled even here**, and both are
    /// v1 scope limits rather than oversights:
    ///
    /// - A proc-triggered FREE cast
    ///   ([`super::CompiledEffect::CastAction`]) always contributes its
    ///   EV/branch-blended damage, and its crit never feeds an `on_crit`
    ///   proc. Tightening this later is additive, not breaking.
    /// - A DoT [`crate::simdef::BuffDef::tick_objective`]'s rate — live or
    ///   snapshot — is always EV-blended, in BOTH modes. A tick is a
    ///   continuous rate, not an event to sample; this is inherited from
    ///   0.2.0 and is why the two modes agree so tightly on DoT totals.
    MonteCarlo {
        /// Number of independent timeline runs (must be `> 0`).
        iterations: u32,
        /// Master seed; iteration `i` derives its own `Pcg32` seed via
        /// `mix_seed(seed, i)`.
        seed: u64,
    },
}

/// Floating-point tolerance for the EV accumulator's `acc >= 1.0` crossing
/// check (see [`Sim::roll_procs_ev`]) — a mathematically-exact crossing can
/// land a hair below `1.0` in `f64` after repeated `+=` of a value with no
/// exact binary representation (`0.3`, notably). Absolute, not relative:
/// this makes the tolerance itself capable of a SPURIOUS early fire only
/// for a `chance` scale down around `~1e-10` (an `acc` that would need on
/// the order of `1e9` qualifying rolls to legitimately reach `1.0` could
/// instead cross the `1.0 - 1e-9` line one roll early) — harmless at every
/// `chance` scale this engine actually models (percent-ish proc rates).
const PROC_FIRE_EPSILON: f64 = 1e-9;

/// Floating-point tolerance for [`Sim::proc_roll_count`]'s whole-number
/// test on a `per_hit` proc's measured `hits_per_use` (P8e): an
/// expression like `2 + 0.1 * 10` lands within a hair of its intended
/// whole number, a genuine `2.5` never does. Deliberately a SEPARATE
/// constant from [`PROC_FIRE_EPSILON`] (the [`HORIZON_DRAIN_LIMIT`]
/// precedent: two judgments that happen to share a value today must stay
/// independently tunable) — this one asks "is this float a whole
/// number?", that one asks "did the accumulator cross 1.0?", and
/// tightening or loosening either should never silently move the other.
/// The values coincide because both police the same phenomenon at the
/// same scale: a short chain of `f64` arithmetic drifting a few ulps
/// (~1e-16) off an exact decimal answer, with real config mistakes
/// (0.5-fractional hits, sub-percent chances) orders of magnitude away.
const HITS_WHOLE_EPSILON: f64 = 1e-9;

/// Hard cap on a `per_hit` proc's roll count for ONE cast (P8e) —
/// [`Sim::proc_roll_count`] fails closed above it rather than let one
/// config line (`hits_per_use: 1e12`) hang the run loop, an engine
/// consumers run inside a browser tab as WASM. `10_000`: real ARPG
/// multi-hit skills measure under a hundred hits per use, so two orders
/// of magnitude of headroom already describes nothing a game models —
/// while staying small enough that even the cap-sized loop is
/// instantaneous. The [`INSTANT_CHAIN_LIMIT`]/[`HORIZON_DRAIN_LIMIT`]
/// precedent: a separate constant per bounded loop, each documenting its
/// own rationale.
///
/// Checking the cap immediately after the whole-number test also closes
/// that test's two large-float edges for free: above 2^53 every `f64` is
/// trivially integral (the whole-number test passes VACUOUSLY — there
/// are no fractions left to detect), and `as u64` would SATURATE beyond
/// ~1.8e19; both regimes are unreachable because any such value already
/// failed this cap by twelve-plus orders of magnitude.
const PER_HIT_ROLL_LIMIT: f64 = 10_000.0;

/// Hard bound on consecutive zero-time (`cast_time == 0.0`, `cooldown ==
/// 0.0`, cost payable) casts chained within ONE decision instant before
/// [`Sim::attempt_decision`] fails closed rather than hang (P6 review/C1)
/// — see that method's doc comment for why such a config has no finite
/// answer to compute in the first place.
const INSTANT_CHAIN_LIMIT: u32 = 10_000;

/// Hard bound on events processed at the fight horizon (`t == duration`)
/// before [`Sim::run_loop`]'s drain fails closed rather than hang — the
/// same fail-closed shape as [`INSTANT_CHAIN_LIMIT`], deliberately a
/// SEPARATE constant rather than a reuse of it.
///
/// Separate because the two bound different things and would want
/// different tuning: `INSTANT_CHAIN_LIMIT` bounds ONE rotation decision's
/// zero-time cast chain (a config with no finite dps at all), while this
/// bounds how many already-scheduled events may resolve at the LAST
/// instant of the fight. Aliasing them would make a future retune of
/// either silently retune the other, for no shared reason beyond both
/// being "some big number".
///
/// It bounds the HORIZON INSTANT ONLY. The run loop is deliberately
/// unbounded at every other instant — it has to be, since a long fight is
/// legitimately many events — and [`INSTANT_CHAIN_LIMIT`] inside
/// [`Sim::attempt_decision`] is the only guard there. Do not read this
/// constant as "the loop is bounded".
///
/// It IS reachable, by a config rather than by a livelock:
/// [`Sim::new`] schedules every inter-phase boundary upfront, and each
/// TRAILING ZERO-WEIGHT PHASE contributes a boundary at exactly
/// `acc == duration`. A scenario ending in more than
/// `HORIZON_DRAIN_LIMIT` zero-weight phases therefore piles that many
/// `PhaseBoundary` events onto the horizon and trips this bound —
/// pathological, but constructible, and pinned by
/// `too_many_zero_weight_phases_at_the_horizon_fails_closed`. Note what
/// that case is NOT: those events were all scheduled at construction, so
/// nothing rescheduled anything, which is why the error text names the
/// pile-up rather than accusing an effect of re-arming.
///
/// A genuine same-instant RESCHEDULING loop is a different animal, and no
/// current code path produces one: [`Sim::handle_buff_expire`] retains
/// only instances with `expire_at > now`, so it can never re-arm at
/// `now`, and [`Sim::attempt_decision`] (the only source of new casts and
/// `Wake`s) is skipped at the horizon. This bound covers that future too
/// — a policy that CAN re-arm at the same instant fails closed here
/// instead of hanging.
const HORIZON_DRAIN_LIMIT: u32 = 10_000;

/// Preallocated executor buffers: a [`Plan`] [`EvalScratch`] (for every
/// `Plan::evaluate_phase` call the sim makes) plus the sim's own extended
/// slot array (see module docs). [`run`] builds one internally per call —
/// CRATE-INTERNAL since 0.4.0 (P8f): the type spent 0.2.0–0.3.0 as public
/// API that was constructible, re-exported, and accepted by NOTHING (the
/// 0.3.0 release review's dead-surface finding). If batch reuse across
/// repeated `run` calls ever earns a `run_with_scratch` variant
/// (mirroring `Plan::scratch`'s role for `evaluate`), THAT is the moment
/// this becomes public again — as a parameter something accepts.
pub(crate) struct SimScratch {
    eval: EvalScratch,
    slots: Vec<f64>,
    /// [`Sim::read_tick_sample`]'s save of `slots` (same width), so a
    /// sampled tick's read restores the array without allocating.
    saved_slots: Vec<f64>,
}

impl SimScratch {
    /// Allocate scratch sized to `plan`/`sim_plan`'s layout.
    pub(crate) fn new(plan: &Plan, sim_plan: &SimPlan) -> Self {
        SimScratch {
            eval: plan.scratch(),
            slots: vec![0.0; sim_plan.slot_width],
            saved_slots: vec![0.0; sim_plan.slot_width],
        }
    }
}

/// Run `sim_plan`'s rotation against `build` in `scenario` under `mode`,
/// producing a [`SimReport`] of computed uptimes/dps. `Mode::Expected` runs
/// once (one internally-owned scratch allocation — batch reuse across
/// repeated `run` calls is a later phase). `Mode::MonteCarlo` runs
/// `iterations` independent timelines (a FRESH `SimScratch`/`Sim`/`Pcg32`
/// each — nothing carries across iterations except the derived seed) and
/// POOLS them: every scalar field in the returned report (`total_damage`,
/// per-action `casts`/`damage`, per-buff `uptime`/`avg_stacks`,
/// `condition_uptime`, per-resource `time_capped`/`time_starved`,
/// `proc_counts`) is the
/// ARITHMETIC MEAN of that field across all `iterations` reports — chosen
/// over "return one representative iteration" because a mean is what a
/// reader actually wants from "run this fight 1000 times" (a single
/// iteration is exactly as arbitrary as its own seed), and chosen over
/// "recompute pooled `dps` from pooled `total_damage`" only in APPEARANCE:
/// since every iteration shares the identical `duration` (a deterministic
/// function of `scenario`, never sampled), `mean(total_damage) / duration`
/// and `mean(dps)` are the SAME number — the two framings coincide exactly
/// here, so "pooled means" is unambiguous. `u64` fields (`casts`,
/// `proc_counts`) round their mean to the nearest whole count. The `dps`
/// DISTRIBUTION itself (mean/std/percentiles across iterations, not
/// pooled into a single number) is reported separately via
/// [`SimReport::distribution`] — `Mode::Expected` leaves that `None` (a
/// single deterministic run has no distribution to report).
///
/// A config with UNBOUNDED zero-time casting — some action whose
/// `cast_time` evaluates to `0`, whose `cooldown` is `0.0`, and whose cost
/// stays payable forever — has no finite `dps` to compute: the rotation
/// would legitimately recast it infinitely many times without time ever
/// advancing. This function does not hang on such a config; it fails
/// closed with a [`PlanError`] naming the offending action and instant
/// once the executor's per-instant decision-chain bound is exceeded
/// (P6 review/C1 — see `Sim::attempt_decision`'s doc comment in the
/// source).
pub fn run(
    plan: &Plan,
    sim_plan: &SimPlan,
    build: &BuildState,
    scenario: &Scenario,
    mode: Mode,
) -> Result<SimReport, PlanError> {
    run_internal(plan, sim_plan, build, scenario, mode, None)
}

type EventSink<'config, 'sink> = &'sink mut dyn FnMut(SimEvent<'config>);

/// Run the simulation and emit resolved events for one zero-based iteration.
///
/// Expected mode has only iteration zero. Monte Carlo runs all requested
/// iterations and returns the usual pooled report. The selected iteration uses
/// its normal RNG stream. The callback receives records synchronously in
/// execution order, so it can write or aggregate them without storing a log.
/// A simulation error may leave a partial stream without a simulation end.
///
/// ```
/// # use rtce::{build::BuildState, plan::{Plan, PlanError}, scenario::Scenario, sim};
/// # fn collect(plan: &Plan, sim_plan: &sim::SimPlan, build: &BuildState,
/// #            scenario: &Scenario) -> Result<(), PlanError> {
/// let mut events = Vec::new();
/// let report = sim::run_with_events(
///     plan, sim_plan, build, scenario, sim::Mode::Expected, 0,
///     |event| events.push(event),
/// )?;
/// assert_eq!(events.last().unwrap().time, report.total.duration);
/// # Ok(())
/// # }
/// ```
pub fn run_with_events<'a>(
    plan: &'a Plan,
    sim_plan: &'a SimPlan,
    build: &'a BuildState,
    scenario: &'a Scenario,
    mode: Mode,
    iteration: u32,
    mut sink: impl FnMut(SimEvent<'a>),
) -> Result<SimReport, PlanError> {
    run_internal(
        plan,
        sim_plan,
        build,
        scenario,
        mode,
        Some((iteration, &mut sink)),
    )
}

fn run_internal<'a>(
    plan: &'a Plan,
    sim_plan: &'a SimPlan,
    build: &'a BuildState,
    scenario: &'a Scenario,
    mode: Mode,
    trace: Option<(u32, EventSink<'a, '_>)>,
) -> Result<SimReport, PlanError> {
    if scenario.phases.is_empty() {
        return Err(PlanError {
            what: "scenario has no phases".into(),
        });
    }
    for phase in &scenario.phases {
        if !phase.weight.is_finite() || phase.weight < 0.0 {
            return Err(PlanError {
                what: format!(
                    "phase `{}` weight must be finite and non-negative, got {}",
                    phase.name, phase.weight
                ),
            });
        }
        // Same silent-NaN class as the weight (P8a follow-up): a
        // utility-only rotation completes with ZERO `Plan` evaluations,
        // so `validate_and_resolve_build_for_phase`'s per-evaluation
        // checks never run on that route, while the NaN still flows
        // through `write_stat_condition_slots` into rule gates and
        // resource regen. Validate once here, before the event loop —
        // through the SAME validators `Plan` resolution calls, so the
        // two levels agree on the message by construction.
        crate::plan::validate_finite_phase_stats(phase)?;
    }
    crate::plan::validate_finite_build(build)?;
    let duration: f64 = scenario.phases.iter().map(|p| p.weight).sum();
    if !duration.is_finite() || duration <= 0.0 {
        return Err(PlanError {
            what: "phase weights must sum > 0 (Level-2 reads weight as seconds)".into(),
        });
    }

    let iterations = match mode {
        Mode::Expected => 1,
        Mode::MonteCarlo { iterations, .. } => iterations,
    };
    if iterations == 0 {
        return Err(PlanError {
            what: "Mode::MonteCarlo requires iterations > 0".into(),
        });
    }
    if let Some((iteration, _)) = &trace {
        if *iteration >= iterations {
            return Err(PlanError {
                what: format!("event iteration {iteration} is out of range (0..{iterations})"),
            });
        }
    }
    match mode {
        Mode::Expected => {
            if let Some(why) = &sim_plan.ev_inexact_removal {
                return Err(PlanError { what: why.clone() });
            }
            if let Some(b) = sim_plan.buffs.iter().find(|b| b.bank.is_some()) {
                return Err(PlanError {
                    what: format!(
                        "buff `{}` has a `bank`, which Mode::Expected does not model: \
                         run it in Mode::MonteCarlo",
                        b.name
                    ),
                });
            }
            if let Some(a) = sim_plan.actions.iter().find(|a| a.free_cast_procs) {
                return Err(PlanError {
                    what: format!(
                        "action `{}` has `free_cast_procs`, which Mode::Expected does not \
                         model: run it in Mode::MonteCarlo",
                        a.name
                    ),
                });
            }
            if let Some(a) = sim_plan.actions.iter().find(|a| a.travel > 0.0) {
                return Err(PlanError {
                    what: format!(
                        "action `{}` has `travel`, which Mode::Expected does not model: \
                         run it in Mode::MonteCarlo",
                        a.name
                    ),
                });
            }
            let scratch = SimScratch::new(plan, sim_plan);
            let mut sim = Sim::new(plan, sim_plan, build, scenario, duration, scratch, None)?;
            if let Some((_, sink)) = trace {
                sim.trace = Some(Trace::new(sink));
            }
            sim.run_loop()?;
            Ok(sim.into_report())
        }
        Mode::MonteCarlo { iterations, seed } => run_monte_carlo(
            plan, sim_plan, build, scenario, duration, iterations, seed, trace,
        ),
    }
}

/// `Mode::MonteCarlo`'s own loop — see [`run`]'s doc comment for the
/// pooling contract this builds.
#[allow(clippy::too_many_arguments)]
fn run_monte_carlo<'a>(
    plan: &'a Plan,
    sim_plan: &'a SimPlan,
    build: &'a BuildState,
    scenario: &'a Scenario,
    duration: f64,
    iterations: u32,
    seed: u64,
    mut trace: Option<(u32, EventSink<'a, '_>)>,
) -> Result<SimReport, PlanError> {
    let n = f64::from(iterations);

    let mut dps_samples: Vec<f64> = Vec::with_capacity(iterations as usize);
    let mut phase_damage_sum: Vec<f64> = vec![0.0; scenario.phases.len()];
    let mut total_damage_sum = 0.0;
    let mut action_casts_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut action_cancelled_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut action_damage_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut buff_uptime_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut buff_stacks_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut buff_applications_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut buff_damage_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut condition_uptime_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut resource_capped_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut resource_starved_sum: BTreeMap<String, f64> = BTreeMap::new();
    let mut proc_count_sum: BTreeMap<String, f64> = BTreeMap::new();

    for i in 0..iterations {
        let iter_seed = mix_seed(seed, u64::from(i));
        let rng = Pcg32::new(iter_seed);
        let scratch = SimScratch::new(plan, sim_plan);
        let mut sim = Sim::new(
            plan,
            sim_plan,
            build,
            scenario,
            duration,
            scratch,
            Some(rng),
        )?;
        if let Some((iteration, sink)) = &mut trace {
            if i == *iteration {
                sim.trace = Some(Trace::new(&mut **sink));
            }
        }
        sim.run_loop()?;
        let report = sim.into_report();

        dps_samples.push(report.total.dps);
        total_damage_sum += report.total.total_damage;
        for (idx, p) in report.phases.iter().enumerate() {
            phase_damage_sum[idx] += p.total_damage;
        }
        for (name, a) in &report.actions {
            *action_casts_sum.entry(name.clone()).or_insert(0.0) += a.casts as f64;
            *action_cancelled_sum.entry(name.clone()).or_insert(0.0) += a.cancelled as f64;
            *action_damage_sum.entry(name.clone()).or_insert(0.0) += a.damage;
        }
        for (name, b) in &report.buffs {
            *buff_uptime_sum.entry(name.clone()).or_insert(0.0) += b.uptime;
            *buff_stacks_sum.entry(name.clone()).or_insert(0.0) += b.avg_stacks;
            *buff_applications_sum.entry(name.clone()).or_insert(0.0) += b.applications as f64;
            *buff_damage_sum.entry(name.clone()).or_insert(0.0) += b.damage;
        }
        for (name, v) in &report.condition_uptime {
            *condition_uptime_sum.entry(name.clone()).or_insert(0.0) += v;
        }
        for (name, r) in &report.resources {
            *resource_capped_sum.entry(name.clone()).or_insert(0.0) += r.time_capped;
            *resource_starved_sum.entry(name.clone()).or_insert(0.0) += r.time_starved;
        }
        for (name, c) in &report.proc_counts {
            *proc_count_sum.entry(name.clone()).or_insert(0.0) += *c as f64;
        }
    }

    let phases: Vec<PhaseReport> = scenario
        .phases
        .iter()
        .zip(phase_damage_sum.iter())
        .map(|(p, &sum)| {
            let dmg = sum / n;
            PhaseReport {
                name: p.name.clone(),
                duration: p.weight,
                total_damage: dmg,
                dps: if p.weight > 0.0 { dmg / p.weight } else { 0.0 },
            }
        })
        .collect();

    let total_damage_mean = total_damage_sum / n;
    let total = Totals {
        duration,
        total_damage: total_damage_mean,
        dps: if duration > 0.0 {
            total_damage_mean / duration
        } else {
            0.0
        },
    };

    let mut actions = BTreeMap::new();
    for (name, casts_sum) in &action_casts_sum {
        let dmg = action_damage_sum.get(name).copied().unwrap_or(0.0) / n;
        let cancelled_sum = action_cancelled_sum.get(name).copied().unwrap_or(0.0);
        actions.insert(
            name.clone(),
            ActionReport {
                casts: (casts_sum / n).round() as u64,
                cancelled: (cancelled_sum / n).round() as u64,
                damage: dmg,
                share: if total_damage_mean > 0.0 {
                    dmg / total_damage_mean
                } else {
                    0.0
                },
            },
        );
    }

    // Both per-buff fields are pooled as plain means, like every other
    // scalar in this report (see `run`'s docs) — the key set is identical
    // across iterations, so one map is built from both accumulators.
    let mut buffs = BTreeMap::new();
    for (name, uptime_sum) in &buff_uptime_sum {
        buffs.insert(
            name.clone(),
            BuffReport {
                applications: (buff_applications_sum.get(name).copied().unwrap_or(0.0) / n).round()
                    as u64,
                damage: buff_damage_sum.get(name).copied().unwrap_or(0.0) / n,
                dps: if duration > 0.0 {
                    buff_damage_sum.get(name).copied().unwrap_or(0.0) / n / duration
                } else {
                    0.0
                },
                uptime: uptime_sum / n,
                avg_stacks: buff_stacks_sum.get(name).copied().unwrap_or(0.0) / n,
            },
        );
    }
    let mut condition_uptime = BTreeMap::new();
    for (name, v) in &condition_uptime_sum {
        condition_uptime.insert(name.clone(), v / n);
    }
    let mut resources = BTreeMap::new();
    for (name, capped) in &resource_capped_sum {
        let starved = resource_starved_sum.get(name).copied().unwrap_or(0.0);
        resources.insert(
            name.clone(),
            ResourceReport {
                time_capped: capped / n,
                time_starved: starved / n,
            },
        );
    }
    let mut proc_counts = BTreeMap::new();
    for (name, sum) in &proc_count_sum {
        proc_counts.insert(name.clone(), (sum / n).round() as u64);
    }

    Ok(SimReport {
        phases,
        total,
        actions,
        buffs,
        condition_uptime,
        resources,
        proc_counts,
        distribution: Some(Distribution::from_samples(&dps_samples)),
    })
}

/// A finite `f64` wrapper with a total order — event times are validated
/// finite at scheduling time (see [`Sim::schedule`]), so `Ord` can never
/// observe a `NaN`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FTime(f64);
impl Eq for FTime {}
impl PartialOrd for FTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for FTime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .partial_cmp(&other.0)
            .expect("event times are finite by construction — see Sim::schedule")
    }
}

/// One entry the discrete-event queue can hold — see module docs for why
/// this list is shorter than the design spec's six named kinds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    /// `action`'s in-flight cast finishes at this time.
    CastComplete { action: usize },
    /// Segment `segment` of `action`'s in-flight segmented cast lands at
    /// this time (see [`Sim::land_segment`]).
    SegmentLand { action: usize, segment: usize },
    /// `buff`'s earliest live instance expires at this time, IF the buff
    /// is still at `generation` (an APPLICATION since this was scheduled
    /// bumps it, making this event stale — processed as a no-op; see
    /// [`Sim::handle_buff_expire`]).
    BuffExpire { buff: usize, generation: u64 },
    /// EV only: the earliest live entry of `ev_uptime: expected` buff
    /// `buff`'s roll log ages out at this time, IF the buff's
    /// `age_generation` still equals `generation` (a reschedule since
    /// bumps it — see [`Sim::handle_expected_age_out`]). Pushed with the
    /// STORED seq of the entry it ages out, so it orders against a
    /// coincident event exactly as that roll's discrete `BuffExpire`
    /// would.
    ExpectedAgeOut { buff: usize, generation: u64 },
    /// The scenario crosses into phase index `phase` at this time.
    PhaseBoundary { phase: usize },
    /// Nothing inherently happens — this entry exists purely to force a
    /// fresh decision attempt at a computed time (cooldown clearing or a
    /// resource becoming affordable; see [`Sim::attempt_decision`]).
    Wake,
    /// [`crate::simdef::SimDefaults::poll`]: like [`Event::Wake`], a
    /// fresh decision while the actor is busy, `poll` seconds after the
    /// decision that scheduled it.
    Poll,
    /// A [`crate::simdef::EffectDef::DelayedCast`] lands: proc `proc`'s
    /// free cast of `action` ([`Sim::free_cast`]) runs now.
    DelayedCast { action: usize, proc: usize },
    /// A travelling cast of `action` ([`crate::simdef::ActionDef::travel`])
    /// hits: its hit procs roll now against `crit`, the outcome sampled at
    /// its landing, with `hits` measured at `measured_at`. `cast_id` is
    /// the landing cast's trace id. `deposits` keys the landing's bank
    /// deposits held for this impact (`Sim::impact_deposits`).
    Impact {
        action: usize,
        crit: CritOutcome,
        hits: f64,
        measured_at: f64,
        cast_id: Option<u64>,
        deposits: u64,
    },
    /// Bank buff `buff` ([`crate::simdef::BuffDef::bank`]) pays its next
    /// tick now, IF it is still at `generation` (its window ending bumps
    /// it; a deposit does not — the tick clock never moves).
    BankTick { buff: usize, generation: u64 },
    /// A reaction to a gain of `buff` ends now
    /// ([`crate::simdef::ReactionDef`]): like [`Event::Wake`], a fresh
    /// decision — IF the buff's reaction is still at `generation` (a
    /// later gain restarts it and bumps it). A stale one decides nothing.
    ReactWake { buff: usize, generation: u64 },
    /// Swing `swing` ([`crate::simdef::SimDef::swings`]) lands now: its
    /// action is free-cast and the next swing scheduled — IF the swing is
    /// still at `generation` (a rescale since bumps it and pushes the
    /// rescaled landing). A stale one does nothing.
    Swing { swing: usize, generation: u64 },
    /// Buff `buff`'s periodic tick ([`crate::simdef::BuffDef::periodic`])
    /// lands now: its action is free-cast and the next tick scheduled —
    /// IF the buff's tick clock is still at `generation` (its window
    /// closing bumps it). A stale one does nothing.
    PeriodicTick { buff: usize, generation: u64 },
}

/// The ordering CLASS of `event` under `order` — the middle key of
/// [`QueueItem`]'s `(time, class_rank, seq)` order, computed ONCE when
/// the item is pushed (rank-at-push: `Ord` has no access to config, and
/// the rank is a pure function of the event kind and the run's
/// [`EventOrder`], which cannot change mid-run — so baking it onto the
/// item keeps the comparator self-contained at the cost of one `u8` per
/// entry, 8 bytes with alignment padding).
///
/// Under [`EventOrder::Scheduled`] this is a CONSTANT — deliberately not
/// a per-kind table — so the order degenerates to the 0.3.0 `(time,
/// seq)` order bit-identically (the untouched suite plus the
/// byte-identical `diablo4_rotation` MC block are the proof). Under
/// [`EventOrder::CompletionsFirst`], `CastComplete` and `SegmentLand`
/// (a segment landing is a partial completion) outrank everything else
/// coincident; `seq` still breaks all residual ties, so seeded MC
/// stays deterministic under every setting.
fn class_rank(event: &Event, order: EventOrder) -> u8 {
    match order {
        EventOrder::Scheduled => 0,
        // No wildcard arm on purpose, in EITHER match: a new `Event`
        // kind (or a new `EventOrder` policy) must choose its class HERE,
        // as a semantic decision — [`EventOrder`]'s docs, the CHANGELOG,
        // and ROADMAP enumerate the outranked kinds BY NAME, so a
        // classification that falls through a `_` would silently
        // contradict all three. The rest class is deliberately ONE rank:
        // within it `seq` still decides (pinned by
        // `within_the_rest_class_seq_still_decides_under_completions_first`
        // — sub-ranking the rest class is NOT behavior-preserving).
        EventOrder::CompletionsFirst => match event {
            // A segment landing is a (partial) completion: it ranks
            // with `CastComplete`.
            Event::CastComplete { .. } | Event::SegmentLand { .. } => 0,
            // An expected buff's age-out is the EV twin of its discrete
            // `BuffExpire`: the same class, so the two realizations order
            // identically against a coincident completion.
            Event::BuffExpire { .. }
            | Event::ExpectedAgeOut { .. }
            | Event::PhaseBoundary { .. }
            | Event::Wake
            | Event::Poll
            // A delayed free cast lands like a proc's effect, not a
            // rotation cast's completion: the rest class. So does a
            // travelling cast's impact.
            | Event::DelayedCast { .. }
            | Event::Impact { .. }
            // A bank tick pays damage like a DoT: the rest class.
            | Event::BankTick { .. }
            // A reaction's end is a wake: the rest class.
            | Event::ReactWake { .. }
            // A swing is a free cast, like a delayed one: the rest class.
            | Event::Swing { .. }
            // So is a periodic tick (a DoT's tick, like a bank's).
            | Event::PeriodicTick { .. } => 1,
        },
    }
}

/// A heap entry: `(time, class_rank, seq, event)`, ordered so the
/// EARLIEST time pops first, same-time ties break by ascending
/// `class_rank` (the configured [`EventOrder`], baked in at push — see
/// [`class_rank`]), and residual ties by ascending `seq` (first
/// scheduled, first processed) — `BinaryHeap` is a max-heap, so all
/// three comparisons are reversed.
struct QueueItem {
    time: FTime,
    /// [`class_rank`] of `event`, computed at push. Constant under the
    /// default order, which makes this field a no-op tiebreak there.
    rank: u8,
    seq: u64,
    event: Event,
}
impl PartialEq for QueueItem {
    fn eq(&self, other: &Self) -> bool {
        // `rank` included for `Eq`/`Ord` consistency, though `seq` is
        // unique per run and decides alone in practice. `event` excluded
        // — it carries no `Ord` (so `cmp` never reads it), and `seq`
        // uniqueness makes it redundant here too.
        self.time == other.time && self.rank == other.rank && self.seq == other.seq
    }
}
impl Eq for QueueItem {}
impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // Every key is compared other-to-self: the max-heap then pops
        // the MINIMUM `(time, rank, seq)` first.
        other
            .time
            .cmp(&self.time)
            .then_with(|| other.rank.cmp(&self.rank))
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// What one pass over an action's cost map found at a decision instant —
/// the two answers [`Sim::attempt_decision`]'s rule walk needs, produced
/// together so a cost EXPRESSION is evaluated once per decision rather
/// than once per question (see [`Sim::afford`]).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Afford {
    /// Every cost is payable right now.
    Now,
    /// Not payable yet; linear regen affords the whole map at this time,
    /// which is strictly later than the decision instant.
    At(f64),
    /// Never payable from here: some cost sits on a resource with
    /// zero/negative regen while short, or exceeds that resource's cap.
    Never,
}

/// A rule whose `when` passed is eligible NOW iff its action's cooldown
/// is ready and its cost payable now — the half of [`Sim::rule_gates`]'s
/// answer both the rotation decision and the cancel scan act on.
/// Whether the GCD lock holds a GCD-bound action in a rule's gates.
#[derive(Clone, Copy)]
enum GcdLock {
    /// The lock counts like a cooldown (every decision, and the default
    /// cancel scan).
    Holds,
    /// The lock is ignored ([`crate::simdef::Rule::interrupt_immediate`]).
    Ignored,
}

fn gates_pass_now(cooldown_ready_at: f64, afford: Afford, now: f64) -> bool {
    cooldown_ready_at <= now && afford == Afford::Now
}

/// Per-action runtime state.
struct ActionRt {
    cooldown_ready_at: f64,
    casts: u64,
    /// Casts of this action cut short by a player cancel (slice 5) —
    /// [`ActionReport::cancelled`].
    cancelled: u64,
    damage: f64,
}

/// Per-resource runtime state: a capped pool with continuous linear regen,
/// lazily settled (see [`Sim::settle_resource`]) rather than ticked.
struct ResourceRt {
    amount: f64,
    last_update: f64,
    time_capped: f64,
    time_starved: f64,
    /// Set when an otherwise-eligible rule is blocked purely by THIS
    /// resource; cleared (flushing the elapsed span into `time_starved`)
    /// the next time this resource is actually spent.
    starved_since: Option<f64>,
    /// Whether some buff's tick objective is `per` this resource
    /// ([`crate::simdef::TickObjective::per`]): only then is
    /// [`ResourceRt::integral`] kept, so a config naming no `per` does no
    /// extra arithmetic at all.
    tracked: bool,
    /// `∫ amount dt` over every span settled so far, the amount being the
    /// one the bare-name sim word reads (`min(amount + regen × dt, max)`).
    /// Kept only when [`ResourceRt::tracked`]; see [`amount_integral`].
    integral: f64,
    /// What the most recently started rotation cast paid of this
    /// resource (`spent.<resource>`): `0.0` when its cost names none of
    /// it, and before the first cast.
    spent: f64,
}

/// `∫₀^dt min(a + g·s, m) ds` — the amount a pool reads over a span it
/// settles across ([`Sim::settle_resource`] and
/// [`Sim::resource_amount_now`] read `min(amount + regen × dt, max)`):
/// linear until it meets the cap, flat after. `a` above `m` (a cap that
/// dropped) reads `m` until a falling line crosses below it. Exact for
/// piecewise-linear pools, which is every pool this executor keeps.
fn amount_integral(a: f64, g: f64, m: f64, dt: f64) -> f64 {
    if dt <= 0.0 {
        return 0.0;
    }
    let end = a + g * dt;
    if a <= m && end <= m {
        // Under the cap throughout (a line between two points under it).
        return 0.5 * (a + end) * dt;
    }
    if a >= m && end >= m {
        // At or above the cap throughout: the reading is the cap.
        return m * dt;
    }
    // Crosses the cap once, at `s*`.
    let cross = (m - a) / g;
    if a < m {
        0.5 * (a + m) * cross + m * (dt - cross)
    } else {
        m * cross + 0.5 * (m + end) * (dt - cross)
    }
}

/// ONE live application of a buff — the unit a [`BuffRt`]'s instance list
/// holds. A binary (non-stacking) buff is the degenerate case: at most one
/// of these, replaced in place on every reapplication.
struct BuffInstance {
    /// The instant this instance expires.
    ///
    /// It MOVES for an instance that is refreshed in place under
    /// [`ReapplyPolicy::AddRefreshAll`] (the shared clock) — which is
    /// exactly why it is the only mutable half of an instance: an expiry
    /// is a property of the WINDOW, and a window can be extended.
    expire_at: f64,
    /// The `tick_objective` rate this instance captured at ITS OWN
    /// application, ticked unchanged to expiry — the DoT half of PoE2
    /// ailment semantics (see [`crate::simdef::TickObjective::snapshot`]).
    ///
    /// Immutable for the life of the instance, including across an
    /// `add_refresh_all` refresh that moves `expire_at`: a captured rate
    /// belongs to the APPLICATION, and no later event re-captures it. The
    /// only way to get a new rate is a new instance.
    ///
    /// `0.0`, and never read, for a live `tick_objective` or a buff that
    /// does not tick at all — [`Sim::snapshot_total`] is the sole reader
    /// and only a snapshot buff reaches it.
    snapshot_rate: f64,
}

/// Salt naming the sampled-tick side streams ([`Pcg32::split`]); buff
/// `bi`'s stream is `split(TICK_STREAM_SALT ^ bi)`.
const TICK_STREAM_SALT: u64 = 0x7469_636B_5F68_6974; // "tick_hit"

/// Salt naming the reaction-time side streams ([`Pcg32::split`]); buff
/// `bi`'s stream is `split(REACT_STREAM_SALT ^ bi)`.
const REACT_STREAM_SALT: u64 = 0x7265_6163_745F_746D; // "react_tm"

/// Salt naming the channel-lag side stream ([`Pcg32::split`]).
const LAG_STREAM_SALT: u64 = 0x6368_616E_5F6C_6167; // "chan_lag"

/// One reaction delay ([`crate::simdef::ReactionDef`]): `max(0,
/// Normal(mean, stddev)) + Exponential(tail)` drawn from `rng` (Monte
/// Carlo), or exactly `mean + tail` without one (EV).
fn draw_reaction(cfg: &CompiledReaction, rng: Option<&mut Pcg32>) -> f64 {
    match rng {
        None => cfg.mean + cfg.tail,
        Some(rng) => {
            let normal = if cfg.stddev > 0.0 {
                // Box–Muller: `1 - u` keeps the log's argument in (0, 1].
                let u1 = 1.0 - rng.next_f64();
                let u2 = rng.next_f64();
                let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
                cfg.mean + cfg.stddev * z
            } else {
                cfg.mean
            };
            let tail = if cfg.tail > 0.0 {
                -cfg.tail * (1.0 - rng.next_f64()).ln()
            } else {
                0.0
            };
            normal.max(0.0) + tail
        }
    }
}

/// One `react.<buff>`-tracked buff's perception state
/// ([`crate::simdef::ReactionDef`]): what the player last perceived and
/// when the pending reaction (if any) ends.
struct ReactRt {
    /// When the latest reaction ends; pending iff `now < at`. `0.0`
    /// before any gain, so nothing is pending at t0.
    at: f64,
    /// The perceived count while a reaction is pending: `react.<buff>`
    /// reads `min(seen, live count)` until `at`, the live count after.
    seen: usize,
    /// Bumped by every gain, so the [`Event::ReactWake`] a restart
    /// superseded recognizes itself as stale. Under
    /// [`ReactGains::Each`] it numbers the pending gains instead: each
    /// wake carries its gain's number.
    generation: u64,
    /// [`ReactGains::Each`] only: the gains not yet folded into `seen`,
    /// as `(perceived at, number)`. Empty under `Restart`.
    pending: Vec<(f64, u64)>,
    /// Monte Carlo: this buff's own delay stream, split off the
    /// iteration's generator before anything draws. `None` in EV, which
    /// uses `mean + tail` and draws nothing.
    rng: Option<Pcg32>,
}

/// A sampled tick's hit clock ([`crate::simdef::TickSample`]): how far the
/// current interval has run, its uniforms, and the weight the live tick's
/// damage is multiplied by until the interval ends.
#[derive(Debug, Clone)]
struct HitClock {
    /// This buff's own stream, split off the iteration's generator in
    /// [`Sim::new`] — no other draw reads it.
    rng: Pcg32,
    /// Fraction of the current interval elapsed, in `[0, 1)`.
    progress: f64,
    /// The current interval's uniforms, one per hit, drawn when it starts
    /// (one unless [`crate::simdef::TickSample::count`] says otherwise).
    us: Vec<f64>,
    /// Hits per interval, as last read (`>= 1`; `1` until a `count` is
    /// read, and for a sample naming none).
    count: usize,
    /// The interval length, as last read (seconds, `> 0`).
    interval: f64,
    /// `hits_weight(us, c, m)` for the chance and multiplier last read.
    weight: f64,
    /// The chance and multiplier last read (so a new interval's weight
    /// can be formed without re-reading them).
    chance: f64,
    multiplier: f64,
}

impl HitClock {
    fn new(rng: Pcg32) -> Self {
        HitClock {
            rng,
            progress: 0.0,
            us: Vec::with_capacity(1),
            count: 1,
            interval: f64::INFINITY,
            weight: 1.0,
            chance: 0.0,
            multiplier: 1.0,
        }
    }

    /// Start a new interval: draw its `count` uniforms and reweight.
    fn start_interval(&mut self) {
        self.progress = 0.0;
        self.us.clear();
        for _ in 0..self.count {
            self.us.push(self.rng.next_f64());
        }
        self.weight = hits_weight(&self.us, self.chance, self.multiplier);
    }

    /// Take a freshly read hit count: before any of the current interval
    /// has run, its draws are topped up (or cut) to it at once; otherwise
    /// it applies from the next interval. A count that did not change
    /// draws nothing.
    fn set_count(&mut self, count: usize) {
        self.count = count;
        if self.progress == 0.0 && !self.us.is_empty() {
            self.us.truncate(count);
            while self.us.len() < count {
                self.us.push(self.rng.next_f64());
            }
        }
    }
}

/// A sampled hit's weight on the tick's expected damage:
/// `(u < c ? m : 1) / (1 + c (m − 1))`, whose mean over `u ~ U[0, 1)` is
/// exactly `1` (see [`crate::simdef::TickSample`]).
fn hit_weight(u: f64, c: f64, m: f64) -> f64 {
    let hit = if u < c { m } else { 1.0 };
    hit / (1.0 + c * (m - 1.0))
}

/// An interval of `n = us.len()` hits' weight: with `k` of the uniforms
/// below `c`, `((n − k) + k m) / n / (1 + c (m − 1))` — the mean of the
/// `n` single-hit weights, so its mean is exactly `1` too
/// ([`crate::simdef::TickSample::count`]). One hit is [`hit_weight`] bit
/// for bit.
fn hits_weight(us: &[f64], c: f64, m: f64) -> f64 {
    match us {
        [u] => hit_weight(*u, c, m),
        // No interval started yet (a clock is read only while its buff is
        // up, so this is never credited).
        [] => 1.0,
        _ => {
            let n = us.len() as f64;
            let k = us.iter().filter(|&&u| u < c).count() as f64;
            ((n - k) + k * m) / n / (1.0 + c * (m - 1.0))
        }
    }
}

/// Per-buff runtime state. A buff is ACTIVE exactly while `instances` is
/// non-empty; the instance list is the single source of truth for the
/// `buff.<name>`/`buff_remaining.<name>` symbols and the effective fold.
/// Its LIVE stack count is [`BuffRt::stacks`] — `instances − spent`,
/// which is the instance count for every policy but
/// [`ReapplyPolicy::AddAsync`].
struct BuffRt {
    /// Number of application events accepted by the executor. This is
    /// deliberately distinct from the live instance count: refreshes and
    /// at-cap replacements are applications too.
    applications: u64,
    /// Damage integrated from this buff's tick objective.
    damage: f64,
    /// Every live application, in application order. Empty = inactive.
    instances: Vec<BuffInstance>,
    /// [`ReapplyPolicy::AddAsync`] only (always `0` otherwise): stacks
    /// SPENT by `remove_stack` whose windows still run. The invariant
    /// every mutation keeps: `spent < instances.len()`, or both are `0`
    /// — a count that reaches `0` ends the buff whole (instances cleared,
    /// `spent` reset), so `instances.is_empty()` still means inactive.
    spent: usize,
    /// Bumped on every APPLICATION — which lets a `BuffExpire` scheduled
    /// against a superseded instance set recognize itself as stale and
    /// no-op. The expiry sweep reuses the CURRENT generation for its
    /// reschedule rather than bumping (see [`Sim::handle_buff_expire`]),
    /// which is what keeps the invariant exact: at most one non-stale
    /// `BuffExpire` on the heap per buff, at `min(expire_at)`.
    generation: u64,
    /// Start of the CURRENT continuous active span (unchanged by a
    /// refresh or a stack-count change — only a drop to ZERO instances
    /// closes the span).
    activated_at: f64,
    /// Seconds accumulated across every CLOSED active span.
    active_seconds: f64,
    /// `tick_objective` integration: the value/time last flushed.
    tick_last_eval: f64,
    tick_rate: f64,
    /// A `per` tick objective only ([`crate::simdef::TickObjective::per`]):
    /// the resource's `∫ amount dt` as of `tick_last_eval`, so the span
    /// since is `tick_rate × (∫ now − this)`. Unread otherwise.
    tick_amount_mark: f64,
    /// Monte Carlo + [`crate::simdef::TickObjective::sample`] only: the
    /// buff's hit clock and its own RNG stream. `None` in EV and for an
    /// unsampled buff, so neither does any extra arithmetic.
    hit: Option<HitClock>,
    /// `∫ stacks dt` over every span already absorbed — the numerator of
    /// the report's `avg_stacks` (see [`Sim::flush_stacks`]).
    stack_seconds: f64,
    /// Start of the span `stack_seconds` has not yet absorbed.
    stack_since: f64,
    /// EV + `ev_uptime: expected` only (empty and unread otherwise): the
    /// live roll log whose weights sum to [`BuffRt::p`]. Such a buff has
    /// no `instances` and never enters `active_buff_set` — it is not
    /// binary.
    log: RollLog,
    /// The cached P(up) right now — `log.live_weight()` as of the last
    /// change, clamped to `[0, 1]`. Changes only inside a
    /// `flush_before_change` / `refresh_after_change` transaction
    /// ([`Sim::set_expected_p`]), so every integrator sees a
    /// piecewise-constant value.
    p: f64,
    /// `∫ P dt` over every span already absorbed — the expected buff's
    /// report `uptime` and `avg_stacks` numerator.
    p_seconds: f64,
    /// Start of the span `p_seconds` has not yet absorbed.
    p_since: f64,
    /// Bumped on every age-out RESCHEDULE, so a superseded
    /// [`Event::ExpectedAgeOut`] recognizes itself as stale.
    age_generation: u64,
    /// `(t_end, seq)` of the live (non-stale) age-out on the heap, if
    /// any — so a roll that does not move the log's earliest entry
    /// pushes nothing.
    age_scheduled: Option<(f64, u64)>,
    /// [`crate::simdef::BuffDef::periodic`] only (zero and unread
    /// otherwise): the tick clock's generation, bumped when the window
    /// closes, staling the pending [`Event::PeriodicTick`].
    periodic_generation: u64,
    /// The last tick's instant (or the clock's start).
    periodic_last: f64,
    /// The period the pending tick was scheduled with.
    periodic_period: f64,
    /// [`crate::simdef::BuffDef::bank`] only (zero and unread otherwise):
    /// the damage banked and not yet paid out.
    bank: f64,
    /// The bank's tick clock: tick `k` falls at `bank_anchor + k × period`
    /// (the first deposit's instant), so tick instants never drift.
    bank_anchor: f64,
    /// Index of the next tick to pay.
    bank_next: u64,
    /// Index of the window's last tick (the window closes on it).
    bank_last: u64,
    /// A gather buff's sum of the damage credited since it went up
    /// ([`crate::simdef::GatherDef`]); `0.0` for every other buff. Zeroed
    /// by the payout, so a new window starts from an empty sum.
    gathered: f64,
}

/// Where a damage credit came from, for [`Sim::gather_credit`].
#[derive(Clone, Copy)]
enum Source {
    /// An action's landing (rotation, free, delayed or swing cast).
    Action(usize),
    /// A buff's ticks, bank ticks or gather payout.
    Buff(usize),
}

impl BuffRt {
    /// The LIVE stack count — `instances − spent` — which everything
    /// that reads a count reads: the fold's per-stack scaling, a live
    /// tick's `rate × stacks`, `stacks.<buff>`, `avg_stacks`, the trace,
    /// reactions and the cap. Equal to `instances.len()` for every policy
    /// but [`ReapplyPolicy::AddAsync`].
    fn stacks(&self) -> usize {
        self.instances.len() - self.spent
    }

    /// End the buff's instance list whole: every window (and so every
    /// pending timer's reason to exist) and the `add_async` spent count.
    fn clear_instances(&mut self) {
        self.instances.clear();
        self.spent = 0;
    }
}

/// One expected buff's per-cast-event accumulator in the EV roll block
/// ([`Sim::land`]): the no-fire products over every proc that considered
/// this cast, the duration captured at the first of them, and the
/// measured hit count a `per_hit` crit-gated proc rolled. Reset after
/// the block logs it — preallocated per buff, never per cast.
#[derive(Clone, Copy)]
struct ExpectedRoll {
    touched: bool,
    nf: NoFire,
    duration: f64,
    hits: u32,
    /// The `seq` consumed at the first contributor's roll — the entry's
    /// ordering key (see [`Sim::log_expected`]).
    seq: u64,
}

impl ExpectedRoll {
    const IDLE: ExpectedRoll = ExpectedRoll {
        touched: false,
        nf: NoFire::ONE,
        duration: 0.0,
        hits: 1,
        seq: 0,
    };
}

/// Per-proc runtime state. `acc` is EV-accumulator-only (untouched in MC
/// mode, which rolls exactly instead — see [`Sim::roll_procs_mc`]);
/// `icd_ready_at`/`fire_count` are shared by both modes.
struct ProcRt {
    /// EV mode only: the accumulator (`+= chance` per qualifying roll NOT
    /// gated by ICD, `-= 1.0` on a fire — see [`Sim::roll_procs_ev`]). A
    /// roll made while `now < icd_ready_at` skips this entirely (ICD is a
    /// hard gate in EV mode too, since P6 review/I1) — `acc` only ever
    /// holds LEFTOVER mass from a previous fire (`< 1.0`, since `>= 1.0`
    /// always fires immediately) plus whatever's accumulated since the ICD
    /// most recently cleared.
    acc: f64,
    icd_ready_at: f64,
    fire_count: u64,
    /// When the chance was last evaluated for a roll (`since_roll.`);
    /// `0.0`, the fight's start, before the first.
    last_roll: f64,
    /// When it last fired (`since_fire.`); `0.0` before the first.
    last_fire: f64,
}

/// A travelling landing's bank deposit, held for its impact
/// ([`crate::simdef::BankDef::impact_scale`]).
struct ImpactDeposit {
    /// The landing's [`Event::Impact`] `deposits` id.
    id: u64,
    /// The bank buff.
    buff: usize,
    /// The deposit as computed at the landing.
    amount: f64,
    /// `impact_scale` at the landing: finite, `> 0`.
    scale: f64,
}

/// ONE cast's world, captured whole at the action's resolved
/// [`Measure`] instant (see [`Sim::capture_world`]) so every `Plan`
/// evaluation in that cast's completion transaction reads the same
/// world: the damage query, `hits_per_use`, the EV `on_crit` weight, and
/// the tick capture of every `ApplyBuff` entry in the action's effects
/// list (P8c — build AND phase, one world per cast).
struct WorldSnapshot {
    /// The build every `Plan` evaluation of this cast reads: the
    /// effective damage build with this action's evaluated `damage.stats`
    /// overlaid (a damaging action), or the plain effective build (a
    /// utility action — captured only when its effects list will read
    /// it).
    build: BuildState,
    /// The effective phase at the measured instant — the ONE-WORLD half
    /// (P8c): this cast's damage query and its `ApplyBuff` tick captures
    /// read THIS phase, never the live one, so a condition an earlier
    /// effects-list entry drives cannot leak into a later entry's
    /// capture (the 0.3.0 400-vs-800 list-reorder incoherence).
    phase: Phase,
    /// The damage half of the measurement — `Some` exactly when the
    /// action deals damage, so this field IS the "is this cast damaging"
    /// discriminant everywhere a snapshot is in hand (one spelling, not
    /// two; `None` for a utility action).
    damage: Option<DamageMeasure>,
}

/// The damage-specific half of a [`WorldSnapshot`]: what a damaging
/// cast's queries need beyond the world itself, measured at the same
/// instant.
struct DamageMeasure {
    /// Evaluated `hits_per_use` (`1.0` when the map omits it).
    hits: f64,
    /// `Mode::Expected` only, and only when the caller rolls procs: the
    /// probability THIS hit crits, used to weight `on_crit` accumulation.
    /// `None` in `Mode::MonteCarlo` (the branch is sampled outright) and
    /// for a proc-triggered free cast (which rolls no procs).
    crit_chance: Option<f64>,
    /// The wall-clock instant this measurement was TAKEN — the capture's
    /// `now`, which under `measure: "cast_start"` precedes the completion
    /// (and therefore the proc rolls) by the cast time. Carried so a
    /// positioned error about a measured value ([`Sim::proc_roll_count`]'s
    /// fractional/over-cap `hits_per_use` rejections) can stamp the
    /// instant the value was MEASURED at, not the instant the error
    /// surfaced (P8f review fix — the two differ exactly when the label
    /// matters most).
    measured_at: f64,
    /// The part (whole action / segment `i`) this measurement belongs to,
    /// so a positioned error about the measured value names the segment
    /// ([`Sim::part_label`]).
    part: Part,
}

/// What one MC cast's crit sampling produced, as the crit-gated proc
/// rolls ([`Sim::roll_procs_mc`]) see it.
///
/// - `Shared(b)`: ONE mask for the whole cast (`crit_rolls` resolved
///   `per_cast`). `b` is the gate for the trigger being rolled —
///   `Shared(true)` for `OnCast`/`OnHit` (every cast/hit qualifies).
///   Exactly the pre-slice-3 `qualifies: bool`, draw order included.
/// - `Counted`: `crit_rolls` resolved `per_hit` — `hits` independent
///   samples of which `crit_hits` crit. A `per_cast` proc qualifies on
///   `crit_hits > 0` (`OnCrit`) / `crit_hits < hits` (`OnNonCrit`); a
///   `per_hit` proc rolls `crit_hits` / `hits − crit_hits` times.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CritOutcome {
    Shared(bool),
    Counted { crit_hits: u64, hits: u64 },
}

/// The crit weight [`Sim::roll_procs_ev`] multiplies a proc's chance by —
/// the EV twin of [`CritOutcome`], chosen by the SAME condition (the
/// action resolves `crit_rolls: per_hit`, the plan has events, and the
/// measured hit count `n != 1`; otherwise `Shared`, so the two modes
/// agree and the "byte-identical when it cannot matter" cells hold).
///
/// - `Shared(w)`: one weight for the whole cast — `1.0` for
///   `OnCast`/`OnHit`, `p` / `1 − p` for `OnCrit` / `OnNonCrit` under a
///   per_cast `crit_rolls`. Exactly the pre-slice-3 `weight: f64`.
/// - `Independent { p_hit, hits }`: `hits` independent hits each with
///   this trigger's per-hit probability `p_hit` (`p` for `OnCrit`,
///   `1 − p` for `OnNonCrit`). A `per_cast` proc's weight is
///   `1 − (1 − p_hit)^hits` (any hit qualifies); a `per_hit` proc with
///   `icd > 0` makes ONE accumulation of `1 − (1 − q)^hits` with
///   `q = chance × p_hit`; a `per_hit` proc with `icd: 0` makes `hits`
///   accumulations of `chance × p_hit`, as it always did.
#[derive(Clone, Copy, PartialEq, Debug)]
enum CritWeight {
    Shared(f64),
    Independent { p_hit: f64, hits: u64 },
}

/// Running integral of one tracked condition's effective value over time
/// (buff-driven while a buff is active, else the current phase's static
/// uptime — see [`Sim::condition_value`]).
///
/// `value` is CLAMPED to `[0, 1]` on the way in — by one LIVE site, in
/// [`Sim::refresh_after_change`] (the seeding clamp in [`Sim::new`] is
/// belt-and-braces: no buff is active yet there). A condition is an uptime
/// FRACTION, and `Plan` clamps it to that range on the way into its slots,
/// so an out-of-range `BuffDef::conditions` value (`marked: 5.0`) folds as
/// `1.0` — but [`Sim::condition_value`] returns the buff's raw number, and
/// integrating THAT would report an uptime of 4.1667 for a condition the
/// math treated as fully up. The scenario branch of `condition_value`
/// already clamps; this makes the buff branch agree, so the diagnostic
/// never disagrees with the value actually used. Report-only: nothing
/// downstream of the report reads this field. Pinned by
/// `a_buff_driven_condition_uptime_is_clamped_like_the_value_that_folds`.
struct CondAccum {
    seconds: f64,
    value: f64,
    since: f64,
}

/// Which part of an action a landing transaction (and every damage,
/// measure and effects helper it calls) reads its `damage`, `effects`
/// and resolved `measure` from — so the helpers are written once for
/// both shapes of cast.
///
/// - `Whole`: the action itself — an unsegmented cast's one completion
///   (and a proc's free cast), reading [`CompiledAction::damage`] /
///   `effects` / `measure`.
/// - `Segment(i)`: segment `i` of a segmented action, reading
///   [`crate::sim::CompiledSegment`]'s fields. The ACTION-level `effects`
///   of a segmented action still run, at its last landing, through
///   `Whole` (a segmented action has no action-level `damage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    Segment(usize),
}

/// The world an `objective.<name>` read is evaluated against (see
/// [`Sim::fill_objective_slots`]): the plain effective build, or one
/// action's ([`Part::Whole`]) / segment's overlay build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectiveWorld {
    Plain,
    Part(usize, Part),
}

struct Trace<'config, 'sink> {
    sink: EventSink<'config, 'sink>,
    last_cast_id: u64,
    cast_id: Option<u64>,
}

impl<'config, 'sink> Trace<'config, 'sink> {
    fn new(sink: EventSink<'config, 'sink>) -> Self {
        Self {
            sink,
            last_cast_id: 0,
            cast_id: None,
        }
    }
}

/// Executor state for one timeline. Read a shared input reference out
/// of `self` before iterating it alongside mutable executor operations.
/// One swing timer's run-time state.
#[derive(Debug, Clone, Copy)]
struct SwingRt {
    /// When the pending swing lands.
    next_at: f64,
    /// The period the pending swing was scheduled with (or last rescaled
    /// to); `None` before the first swing, whose `start` never rescales.
    period: Option<f64>,
    /// Bumped by each rescale, staling the [`Event::Swing`] it replaces
    /// (and by a buff-gated swing's start or stop).
    generation: u64,
    /// Whether the clock runs: always for an ungated swing; for a
    /// buff-gated one ([`crate::simdef::SwingDef::buff`]) while its buff
    /// is up.
    active: bool,
}

/// Who free-cast an action: a proc's effect or a swing timer (named as
/// the cast's `triggered_by` in the trace).
#[derive(Debug, Clone, Copy)]
enum FreeBy {
    Proc(usize),
    Swing(usize),
    Periodic(usize),
}

struct Sim<'a, 'sink> {
    plan: &'a Plan,
    sim_plan: &'a SimPlan,
    build: &'a BuildState,
    scenario: &'a Scenario,

    time: f64,
    duration: f64,
    seq: u64,
    heap: BinaryHeap<QueueItem>,
    trace: Option<Trace<'a, 'sink>>,
    mid_cast: bool,
    /// When the global cooldown lock releases: a GCD-bound action may
    /// begin only at or after this instant (see
    /// [`crate::simdef::SimDefaults::gcd`]). `0.0` before any GCD-bound
    /// cast, so a config without a GCD never reads anything else.
    gcd_ready_at: f64,
    /// Segment count of the in-flight SEGMENTED cast; `0` while idle and
    /// for every unsegmented action. Set by [`Sim::begin_cast`], cleared
    /// with `segments_done` at the last landing. Feeds the reserved sim
    /// word `segments_remain` (`segments_total - segments_done`).
    segments_total: u32,
    /// Segments landed so far in the in-flight segmented cast (`0` while
    /// idle / unsegmented). Incremented at each landing BEFORE that
    /// landing's measure; feeds the reserved sim word `segments_done`.
    segments_done: u32,
    /// Index (into [`SimPlan::rules`]) of the rotation rule that started
    /// the in-flight cast — or, between casts, the most recent one. Set
    /// immediately BEFORE every rotation [`Sim::begin_cast`] (by
    /// [`Sim::attempt_decision`], and by [`Sim::try_cancel`] for the
    /// replacement it begins), so a segment landing synchronously inside
    /// `begin_cast` already sees its own rule. Read only by
    /// [`Sim::try_cancel`] at a non-last segment boundary. `None` before
    /// the first rotation cast.
    cast_rule: Option<usize>,
    /// The rotation cast in flight and when its in-flight part lands
    /// (the cast's completion, or for a segmented cast its in-flight
    /// segment's landing): `casting.<action>` and `cast_remaining`. Set
    /// when a timed cast or segment is scheduled, cleared when the cast
    /// ends (its last landing, or a cancel). An in-cast action
    /// ([`crate::simdef::Rule::while_casting`]) never sets it.
    in_flight: Option<(usize, f64)>,
    /// The most recent GCD-bound action to BEGIN (`prev_gcd.<action>`).
    prev_gcd: Option<usize>,
    /// A [`Event::Poll`] is queued.
    poll_pending: bool,
    /// An in-cast action ([`crate::simdef::Rule::while_casting`]) is
    /// being cast inside the in-flight cast: its landing must not end
    /// the outer cast ([`Sim::land`]).
    in_cast: bool,
    /// No rule may start before this time: the end of the latest
    /// [`crate::simdef::SimDefaults::channel_lag`]. `0.0` until a
    /// channel ends (and always without the block).
    lag_until: f64,
    /// Monte Carlo with `channel_lag`: its own delay stream, split off
    /// the iteration's generator before anything draws. `None` in EV and
    /// without the block.
    lag_rng: Option<Pcg32>,
    /// The [`WorldSnapshot`] captured at cast START for the single
    /// in-flight cast, when its resolved measure is
    /// [`Measure::CastStart`] — set by [`Sim::begin_cast`] when it
    /// schedules a timed cast, consumed (`take`n) by
    /// [`Sim::complete_cast`]. For a segmented cast it holds the
    /// in-flight SEGMENT's start-of-segment capture instead (set by
    /// [`Sim::start_segment`], consumed by that segment's landing) —
    /// still one at a time, since segments land in sequence. `None`
    /// while no cast is in flight, for every `cast_complete`-measured
    /// action, and for instant casts
    /// (which always measure in the completion transaction — the two
    /// instants coincide there, see [`Measure`]). At most one cast is
    /// ever in flight (`mid_cast` gates the rotation) and nothing that
    /// resolves between a begin and its completion (buff expiries, phase
    /// boundaries, wakes) can start another, so ONE slot is the whole
    /// storage story — the queue's `CastComplete` entry stays `Copy` and
    /// never carries the snapshot.
    pending_snapshot: Option<WorldSnapshot>,
    /// Bank deposits waiting for their travelling cast's impact
    /// ([`crate::simdef::BankDef::impact_scale`]), in landing then buff
    /// order. Empty (never allocated) unless a bank sets it.
    impact_deposits: Vec<ImpactDeposit>,
    /// The last id handed to a travelling landing's [`Event::Impact`]
    /// (its `deposits` key into `impact_deposits`).
    last_impact: u64,

    actions: Vec<ActionRt>,
    resources: Vec<ResourceRt>,
    resource_max: Vec<f64>,
    resource_regen: Vec<f64>,
    buffs: Vec<BuffRt>,
    active_buff_set: Vec<usize>,
    procs: Vec<ProcRt>,
    swings: Vec<SwingRt>,

    current_phase: usize,
    phase_damage: Vec<f64>,

    /// Current phase's stats, with uptimes overridden by the buff
    /// precedence rule — refreshed only on a state change (see
    /// [`Sim::refresh_after_change`]).
    effective_phase: Phase,
    /// Base build's stats + every active buff's bucket contributions.
    effective_damage_build: BuildState,

    scratch: SimScratch,

    /// `Some` in `Mode::MonteCarlo` (this iteration's own [`Pcg32`], never
    /// shared across iterations); `None` in `Mode::Expected`. Every method
    /// that branches on execution fidelity does so via `self.rng.is_some()`
    /// / `self.rng.as_mut()` rather than a separate `Mode` field — the RNG's
    /// presence IS the mode, by construction (see [`Sim::new`]).
    rng: Option<Pcg32>,

    /// Every condition name that ever appears in a scenario phase's
    /// uptimes or a buff's `conditions` map — the reporting surface for
    /// `condition_uptime`.
    condition_names: Vec<String>,
    condition_accum: BTreeMap<String, CondAccum>,

    total_damage: f64,

    /// `ev_expected[bi]`: buff `bi` is `ev_uptime: expected` AND this is
    /// an EV run. All `false` in Monte Carlo, where the knob does nothing.
    ev_expected: Vec<bool>,
    /// The indices with `ev_expected` set, in index order (empty in MC).
    expected_list: Vec<usize>,
    /// The indices of the buffs with a [`crate::simdef::BuffDef::gather`],
    /// in index order (empty for most configs).
    gather_list: Vec<usize>,
    /// Per-buff scratch for the EV roll block — see [`ExpectedRoll`].
    expected_rolls: Vec<ExpectedRoll>,
    /// Per buff: `Some` exactly for the buffs some `react.<buff>` reads
    /// ([`super::CompiledReaction::buffs`]); `None` for every other buff,
    /// and for all of them without `defaults.reaction`.
    reacts: Vec<Option<ReactRt>>,

    /// Test-only bookkeeping: live age-outs pushed / handled.
    #[cfg(test)]
    age_outs_scheduled: u32,
    /// Test-only: `(t, P)` right after each roll is logged.
    #[cfg(test)]
    p_after_roll: Vec<(f64, f64)>,
    #[cfg(test)]
    age_outs_handled: u32,
}

impl<'a> Sim<'a, '_> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        plan: &'a Plan,
        sim_plan: &'a SimPlan,
        build: &'a BuildState,
        scenario: &'a Scenario,
        duration: f64,
        scratch: SimScratch,
        rng: Option<Pcg32>,
    ) -> Result<Self, PlanError> {
        let n_actions = sim_plan.actions.len();
        let n_resources = sim_plan.resources.len();
        let n_buffs = sim_plan.buffs.len();
        let n_procs = sim_plan.procs.len();

        let mut condition_set = BTreeSet::new();
        for p in &scenario.phases {
            for k in p.uptimes.keys() {
                condition_set.insert(k.clone());
            }
        }
        for b in &sim_plan.buffs {
            for k in b.conditions.keys() {
                condition_set.insert(k.clone());
            }
        }
        let condition_names: Vec<String> = condition_set.into_iter().collect();
        let ev_expected: Vec<bool> = sim_plan
            .buffs
            .iter()
            .map(|b| rng.is_none() && b.ev_uptime == EvUptime::Expected)
            .collect();
        let expected_list: Vec<usize> = (0..n_buffs).filter(|&bi| ev_expected[bi]).collect();

        // Split BEFORE the run draws anything, and without advancing
        // the iteration's generator — so a SimDef without `reaction`
        // (or with nothing reading it) draws exactly as before.
        let reacts: Vec<Option<ReactRt>> = (0..n_buffs)
            .map(|bi| {
                let tracked = sim_plan
                    .reaction
                    .as_ref()
                    .is_some_and(|r| r.buffs.contains(&bi));
                tracked.then(|| ReactRt {
                    at: 0.0,
                    seen: 0,
                    generation: 0,
                    pending: Vec::new(),
                    rng: rng.as_ref().map(|r| r.split(REACT_STREAM_SALT ^ bi as u64)),
                })
            })
            .collect();
        let mut sim = Sim {
            plan,
            sim_plan,
            build,
            scenario,
            time: 0.0,
            duration,
            seq: 0,
            heap: BinaryHeap::new(),
            trace: None,
            mid_cast: false,
            in_flight: None,
            prev_gcd: None,
            poll_pending: false,
            in_cast: false,
            lag_until: 0.0,
            lag_rng: sim_plan
                .channel_lag
                .and(rng.as_ref())
                .map(|r| r.split(LAG_STREAM_SALT)),
            gcd_ready_at: 0.0,
            segments_total: 0,
            segments_done: 0,
            cast_rule: None,
            pending_snapshot: None,
            impact_deposits: Vec::new(),
            last_impact: 0,
            actions: (0..n_actions)
                .map(|_| ActionRt {
                    cooldown_ready_at: 0.0,
                    casts: 0,
                    cancelled: 0,
                    damage: 0.0,
                })
                .collect(),
            resources: (0..n_resources)
                .map(|_| ResourceRt {
                    amount: 0.0,
                    last_update: 0.0,
                    time_capped: 0.0,
                    time_starved: 0.0,
                    starved_since: None,
                    tracked: false,
                    integral: 0.0,
                    spent: 0.0,
                })
                .collect(),
            resource_max: vec![0.0; n_resources],
            resource_regen: vec![0.0; n_resources],
            buffs: (0..n_buffs)
                .map(|bi| BuffRt {
                    applications: 0,
                    damage: 0.0,
                    instances: Vec::new(),
                    spent: 0,
                    generation: 0,
                    activated_at: 0.0,
                    active_seconds: 0.0,
                    tick_last_eval: 0.0,
                    tick_rate: 0.0,
                    tick_amount_mark: 0.0,
                    // Split BEFORE the run draws anything, and without
                    // advancing the iteration's generator.
                    hit: match (&rng, &sim_plan.buffs[bi].tick_sample) {
                        (Some(r), Some(_)) => {
                            Some(HitClock::new(r.split(TICK_STREAM_SALT ^ bi as u64)))
                        }
                        _ => None,
                    },
                    stack_seconds: 0.0,
                    stack_since: 0.0,
                    log: RollLog::default(),
                    p: 0.0,
                    p_seconds: 0.0,
                    p_since: 0.0,
                    age_generation: 0,
                    age_scheduled: None,
                    periodic_generation: 0,
                    periodic_last: 0.0,
                    periodic_period: 0.0,
                    bank: 0.0,
                    bank_anchor: 0.0,
                    bank_next: 0,
                    bank_last: 0,
                    gathered: 0.0,
                })
                .collect(),
            active_buff_set: Vec::new(),
            procs: (0..n_procs)
                .map(|_| ProcRt {
                    acc: 0.0,
                    icd_ready_at: 0.0,
                    fire_count: 0,
                    last_roll: 0.0,
                    last_fire: 0.0,
                })
                .collect(),
            swings: sim_plan
                .swings
                .iter()
                .map(|w| SwingRt {
                    next_at: w.start,
                    period: None,
                    generation: 0,
                    active: w.buff.is_none(),
                })
                .collect(),
            current_phase: 0,
            phase_damage: vec![0.0; scenario.phases.len()],
            effective_phase: scenario.phases[0].clone(),
            effective_damage_build: build.clone(),
            scratch,
            rng,
            condition_names,
            condition_accum: BTreeMap::new(),
            total_damage: 0.0,
            ev_expected,
            expected_list,
            gather_list: (0..n_buffs)
                .filter(|&bi| sim_plan.buffs[bi].gather.is_some())
                .collect(),
            expected_rolls: vec![ExpectedRoll::IDLE; n_buffs],
            reacts,
            #[cfg(test)]
            age_outs_scheduled: 0,
            #[cfg(test)]
            p_after_roll: Vec::new(),
            #[cfg(test)]
            age_outs_handled: 0,
        };

        for name in sim.condition_names.clone() {
            // Belt-and-braces, and DEAD as written: `active_buff_set` was
            // seeded empty just above, so `condition_value` can only take
            // its scenario branch here — and that branch already clamps.
            // The one LIVE clamp for `CondAccum::value` is the one in
            // `refresh_after_change`, where a buff CAN be driving it.
            let v = sim.condition_value(&name).clamp(0.0, 1.0);
            sim.condition_accum.insert(
                name,
                CondAccum {
                    seconds: 0.0,
                    value: v,
                    since: 0.0,
                },
            );
        }

        for b in &sim_plan.buffs {
            if let Some(ri) = b.tick_objective.and_then(|t| t.per) {
                sim.resources[ri].tracked = true;
            }
        }
        sim.refresh_effective_state()?;
        for ri in 0..n_resources {
            let max = sim.resource_max[ri];
            let amount = match &sim_plan.resources[ri].initial {
                Some(p) => {
                    let x = p.eval(&sim.scratch.slots);
                    if !(x.is_finite() && (0.0..=max).contains(&x)) {
                        return Err(PlanError {
                            what: format!(
                                "resource `{}` initial evaluated to {x} (must be finite \
                                 and in [0, max {max}])",
                                sim_plan.resources[ri].name
                            ),
                        });
                    }
                    x
                }
                None => max,
            };
            sim.resources[ri].amount = amount;
            sim.resources[ri].last_update = 0.0;
        }

        // Phase boundaries are known upfront (weights are static config) —
        // schedule every boundary BETWEEN phases now (the last phase's end
        // is just `duration`, needing no event; see module docs on `End`).
        let mut acc = 0.0;
        for (i, p) in scenario.phases.iter().enumerate() {
            acc += p.weight;
            if i + 1 < scenario.phases.len() {
                sim.schedule(acc, Event::PhaseBoundary { phase: i + 1 })?;
            }
        }
        for (si, w) in sim_plan.swings.iter().enumerate() {
            if w.buff.is_some() {
                // A buff-gated swing starts when its buff goes up.
                continue;
            }
            sim.schedule(
                w.start,
                Event::Swing {
                    swing: si,
                    generation: 0,
                },
            )?;
        }

        Ok(sim)
    }

    fn emit(&mut self, kind: SimEventKind<'a>) {
        if let Some(trace) = &mut self.trace {
            (trace.sink)(SimEvent::new(self.time, kind));
        }
    }

    fn traced_cast_id(&self) -> Option<u64> {
        self.trace.as_ref().and_then(|trace| trace.cast_id)
    }

    fn trace_cast_start(
        &mut self,
        action: usize,
        cooldown_ready_at: Option<f64>,
        gcd_ready_at: Option<f64>,
        by: Option<FreeBy>,
    ) {
        if let Some(trace) = &mut self.trace {
            trace.last_cast_id += 1;
            let cast_id = trace.last_cast_id;
            trace.cast_id = Some(cast_id);
            self.emit(SimEventKind::CastStarted {
                action: &self.sim_plan.actions[action].name,
                cast_id,
                rule: if by.is_none() { self.cast_rule } else { None },
                triggered_by: by.map(|b| match b {
                    FreeBy::Proc(pi) => self.sim_plan.procs[pi].name.as_str(),
                    FreeBy::Swing(si) => self.sim_plan.swings[si].name.as_str(),
                    FreeBy::Periodic(bi) => self.sim_plan.buffs[bi].name.as_str(),
                }),
                cooldown_ready_at,
                gcd_ready_at,
            });
        }
    }

    fn trace_resource(&mut self, ri: usize, change: ResourceChange, cast_id: Option<u64>) {
        if self.trace.is_some() {
            self.emit(SimEventKind::ResourceChanged {
                resource: &self.sim_plan.resources[ri].name,
                change,
                amount: self.resource_amount_now(ri, self.time),
                max: self.resource_max[ri],
                regen_per_second: self.resource_regen[ri],
                cast_id,
            });
        }
    }

    /// Push `event` at `time`, validating finiteness fail-closed (cast
    /// times/durations are expression-derived, never guessed to be sane).
    ///
    /// PRECONDITION: `time >= self.time` — nothing is ever scheduled into
    /// the past. This is what makes the executor's clock MONOTONE, which
    /// [`Sim::run_loop`]'s `at_horizon` flag depends on (an event pushed
    /// behind the clock would sort ahead of it and flip that flag back to
    /// false mid-drain). It is upheld at every call site rather than
    /// re-checked here, and the checks that uphold it are load-bearing:
    ///
    /// - the phase boundaries in [`Sim::new`] run off a non-decreasing
    ///   `acc` from `self.time == 0.0`, since a negative phase weight is
    ///   rejected by [`run`];
    /// - `now + duration` in [`Sim::apply_buff`] and `now + cooldown`
    ///   go through [`Sim::eval_quantity`], which is
    ///   [`Sim::eval_field`] with `nonneg` — a negative buff duration is a
    ///   fail-closed run error at application, never an expiry behind the
    ///   clock;
    /// - `now + ct` in [`Sim::begin_cast`] rejects `ct < 0.0` explicitly;
    /// - [`Sim::handle_buff_expire`] reschedules only at an `expire_at >
    ///   now` it just retained;
    /// - the `Wake` in [`Sim::attempt_decision`] is `max(cd_ready,
    ///   resource_time)` where `resource_time` is `now` or a future
    ///   affordability crossing.
    ///
    /// So a redundant `time < self.time` check here would be unreachable
    /// code guarding an invariant already enforced where it can be
    /// enforced with a MEANINGFUL message (naming the field and the
    /// instant, rather than "the queue went backwards").
    fn schedule(&mut self, time: f64, event: Event) -> Result<(), PlanError> {
        self.seq += 1;
        self.schedule_with_seq(time, event, self.seq)
    }

    /// [`Sim::schedule`] with a caller-chosen `seq` and no `seq`
    /// consumption: the push itself, finiteness-checked the same way.
    /// [`Sim::schedule`] consumes the next `seq` and delegates here; the
    /// one other caller is the expected-uptime age-out, which reuses the
    /// seq its roll-log entry consumed at the roll (see
    /// [`Event::ExpectedAgeOut`]) — duplicate keys on the heap are fine,
    /// since a stale duplicate is a generation-guarded no-op.
    fn schedule_with_seq(&mut self, time: f64, event: Event, seq: u64) -> Result<(), PlanError> {
        if !time.is_finite() || time < 0.0 {
            return Err(PlanError {
                what: format!("sim: scheduled a non-finite/negative time ({time}) for {event:?}"),
            });
        }
        self.heap.push(QueueItem {
            time: FTime(time),
            rank: class_rank(&event, self.sim_plan.event_order),
            seq,
            event,
        });
        Ok(())
    }

    /// The effective value of condition `name` right now: an active buff
    /// driving it WINS over the current phase's static uptime (spec
    /// precedence rule); first match in buff-index order if more than one
    /// active buff drives the same name.
    ///
    /// A condition driven by an EV `ev_uptime: expected` buff `bi` (see
    /// [`SimPlan::condition_expected`]) is instead the EXPECTATION of
    /// that rule: `P·v + (1 − P)·static`, with `static` the current
    /// phase's uptime, clamped exactly as the plain branch clamps it, and
    /// `v` left as raw as an active buff's value is. `sim::compile`
    /// guarantees no other buff drives such a condition, so there is no
    /// precedence to resolve. It is re-read at every refold — each P
    /// step (roll, age-out) AND each phase boundary, where the static
    /// half moves under an unchanged P. At P = 0 it is exactly `static`,
    /// at P = 1 exactly `v`. In MC `ev_expected` is all-false, so this
    /// branch never runs there.
    fn condition_value(&self, name: &str) -> f64 {
        let static_uptime = || {
            self.scenario.phases[self.current_phase]
                .uptimes
                .get(name)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, 1.0)
        };
        if let Some(&bi) = self.sim_plan.condition_expected.get(name) {
            if self.ev_expected[bi] {
                let p = self.buffs[bi].p;
                let v = self.sim_plan.buffs[bi].conditions[name];
                return p * v + (1.0 - p) * static_uptime();
            }
        }
        for &bi in &self.active_buff_set {
            if let Some(v) = self.sim_plan.buffs[bi].conditions.get(name) {
                return *v;
            }
        }
        static_uptime()
    }

    /// Recompute everything derived from `(current_phase, active_buff_set)`:
    /// `effective_phase`, the sim slot array's stat/condition prefix, the
    /// resources' cached `max`/`regen_per_sec`, and `effective_damage_build`.
    /// Call between [`Sim::flush_before_change`] and
    /// [`Sim::refresh_after_change`] whenever either input actually
    /// changes — never per cast/tick.
    fn refresh_effective_state(&mut self) -> Result<(), PlanError> {
        let phase = &self.scenario.phases[self.current_phase];
        let mut uptimes = phase.uptimes.clone();
        for name in &self.condition_names {
            uptimes.insert(name.clone(), self.condition_value(name));
        }
        self.effective_phase = Phase {
            name: phase.name.clone(),
            weight: 1.0,
            uptimes,
            stats: phase.stats.clone(),
        };

        self.plan.write_stat_condition_slots(
            self.build,
            &self.effective_phase,
            &mut self.scratch.slots,
        )?;
        // A resource's `max`/`regen_per_sec` may legally name sim state
        // (`time`, `buff.<b>`, another resource…), not just stats and
        // conditions, so refresh the time-varying tail before re-deriving
        // them: they are then evaluated against the state that CAUSED
        // this refold, uniformly at every call site (buff applied, buff
        // expired, phase boundary, and `Sim::new`'s initial fold, where
        // the tail is all-zero by construction). Without this, the
        // freshness of the tail here would depend on which caller last
        // happened to refresh it — silently, since a stale read is just
        // a wrong number. See `Sim::apply_buff` for why the buff flags are
        // already correct by this point.
        self.refresh_time_varying_slots();
        // Settle every pool at the OUTGOING max/regen before re-deriving
        // them: the span since each pool's `last_update` ran at the old
        // rate, and the new rate applies only from this refold onward.
        // Settling first matters even though pools are otherwise settled
        // lazily — the next settle (a cost, a gain, `finalize`) would
        // otherwise apply the NEW rate and cap to that whole earlier span.
        // A no-op at `Sim::new`'s initial fold (`dt == 0`). Settling does not
        // change any pool's current amount as the slot tail reads it, so the
        // tail refreshed above stays correct. Pinned by
        // `resource_refold_settles_at_the_old_rate_first`.
        let now = self.time;
        for ri in 0..self.resources.len() {
            self.settle_resource(ri, now);
        }
        for (ri, r) in self.sim_plan.resources.iter().enumerate() {
            let max = r.max.eval(&self.scratch.slots);
            let regen = r.regen_per_sec.eval(&self.scratch.slots);
            let limits_changed = self.trace.is_some()
                && (self.resource_max[ri] != max || self.resource_regen[ri] != regen);
            self.resource_max[ri] = max;
            self.resource_regen[ri] = regen;
            if limits_changed {
                self.trace_resource(ri, ResourceChange::Limits, None);
            }
        }

        let mut contributions = self.build.contributions.clone();
        for &bi in &self.active_buff_set {
            // Per-stack: the VALUE is scaled by the live instance count,
            // rather than the contribution being repeated `stacks` times.
            // The two agree in a `sum`/`summed_group` bucket and differ in
            // a `product` one — 3 stacks of `+10` fold as `×1.30`, not
            // `×1.10³` — and scaling the value is the reading a config
            // author gets by writing the per-stack magnitude once (see
            // `simdef::BuffDef`). A one-instance buff multiplies by
            // exactly `1.0`, which is the identity on every `f64`.
            let stacks = self.buffs[bi].stacks() as f64;
            contributions.extend(self.sim_plan.buffs[bi].contributions.iter().map(|c| {
                let mut c = c.clone();
                c.value *= stacks;
                c
            }));
        }
        // An EV expected buff is never in `active_buff_set`: it folds
        // here instead, AFTER the active buffs' contributions (not in
        // buff-index order), at `value × P` — the expected value, by linearity
        // for one buff, and the same per-value scaling `stacks` uses
        // above. P = 0 folds nothing (the buff is certainly down); a
        // zero-valued contribution is the identity in every fold kind
        // anyway, so the skip only saves the clones. Empty in MC.
        // Fold-order caveat: `sum` buckets add in this order, so when a
        // LOWER-index expected buff shares a `sum` bucket with an active
        // buff, discrete (index order) and expected can differ by a ULP.
        for &bi in &self.expected_list {
            let p = self.buffs[bi].p;
            if p == 0.0 {
                continue;
            }
            contributions.extend(self.sim_plan.buffs[bi].contributions.iter().map(|c| {
                let mut c = c.clone();
                c.value *= p;
                c
            }));
        }
        self.effective_damage_build = BuildState {
            stats: self.build.stats.clone(),
            contributions,
        };
        Ok(())
    }

    /// Flush condition-uptime and `tick_objective` integration up to `now`
    /// USING THE STATE BEFORE the caller's upcoming change (must run
    /// before `current_phase`/`active_buff_set` are mutated, so elapsed
    /// time is attributed to the OLD phase/buff set).
    fn flush_before_change(&mut self) {
        let now = self.time;
        self.flush_conditions(now);
        self.flush_ticks(now);
        self.flush_expected(now);
    }

    /// Absorb each expected buff's elapsed span into `∫ P dt` at its
    /// CURRENT P, then restart the span at `now`. A no-op in MC (the
    /// list is empty there) and for a config with no expected buff.
    fn flush_expected(&mut self, now: f64) {
        for &bi in &self.expected_list {
            let b = &mut self.buffs[bi];
            b.p_seconds += (now - b.p_since) * b.p;
            b.p_since = now;
        }
    }

    fn flush_conditions(&mut self, now: f64) {
        for e in self.condition_accum.values_mut() {
            let elapsed = now - e.since;
            e.seconds += elapsed * e.value;
            e.since = now;
        }
    }

    /// Credit every ticking buff's DoT damage since its last flush at
    /// its current `tick_rate`: the active buffs, plus each EV expected
    /// buff with a (necessarily live) `tick_objective`, whose rate
    /// [`Sim::refresh_after_change`] set to `rate × P`.
    fn flush_ticks(&mut self, now: f64) {
        for k in 0..self.active_buff_set.len() + self.expected_list.len() {
            let bi = match k.checked_sub(self.active_buff_set.len()) {
                None => self.active_buff_set[k],
                Some(j) => self.expected_list[j],
            };
            if let Some(tick) = self.sim_plan.buffs[bi].tick_objective {
                // A `per` tick integrates `rate × amount(t)`: the rate is
                // constant since the last flush, so the span is the rate
                // times the amount's integral over it.
                let per = tick.per.map(|ri| self.resource_integral_now(ri, now));
                let b = &mut self.buffs[bi];
                let since = b.tick_last_eval;
                let dmg = match (per, b.hit.as_mut()) {
                    // A sampled tick (MC only; `sim::compile` rejects it
                    // with `per`): each stretch of the span is credited
                    // at its interval's weight, and an interval ending
                    // inside the span starts the next one there.
                    (None, Some(hit)) => {
                        let rate = b.tick_rate;
                        let mut t = since;
                        let mut dmg = 0.0;
                        loop {
                            let hit_at = t + (1.0 - hit.progress) * hit.interval;
                            if hit_at <= now {
                                dmg += (hit_at - t) * rate * hit.weight;
                                t = hit_at;
                                hit.start_interval();
                            } else {
                                dmg += (now - t) * rate * hit.weight;
                                hit.progress += (now - t) / hit.interval;
                                break;
                            }
                        }
                        dmg
                    }
                    (None, None) => (now - since) * b.tick_rate,
                    (Some(i), _) => {
                        let amount_seconds = i - b.tick_amount_mark;
                        b.tick_amount_mark = i;
                        amount_seconds * b.tick_rate
                    }
                };
                b.tick_last_eval = now;
                b.damage += dmg;
                self.total_damage += dmg;
                self.phase_damage[self.current_phase] += dmg;
                self.gather_credit(Source::Buff(bi), dmg);
                if self.trace.is_some() && dmg != 0.0 {
                    self.emit(SimEventKind::BuffDamage {
                        buff: &self.sim_plan.buffs[bi].name,
                        since,
                        damage: dmg,
                    });
                }
            }
        }
    }

    /// The other half of a state-change transaction: after the caller has
    /// mutated `current_phase`/`active_buff_set`, refold everything
    /// derived from them and reset the condition/tick integrators to
    /// start counting the NEW value from `now`.
    fn refresh_after_change(&mut self) -> Result<(), PlanError> {
        let now = self.time;
        self.refresh_effective_state()?;
        for name in self.condition_names.clone() {
            // Clamped: see `CondAccum`. The UNCLAMPED value still drives
            // `effective_phase` above, where `Plan` clamps it itself.
            let v = self.condition_value(&name).clamp(0.0, 1.0);
            let e = self
                .condition_accum
                .get_mut(&name)
                .expect("seeded in Sim::new for every tracked condition");
            e.value = v;
            e.since = now;
        }
        let active = self.active_buff_set.clone();
        for bi in active {
            if let Some(tick) = self.sim_plan.buffs[bi].tick_objective {
                let rate = if tick.snapshot {
                    // Each instance ticks the rate IT captured, so the
                    // buff's rate is the plain SUM — the stack count is
                    // already inherent in it, and multiplying by the count
                    // again would integrate `∫ stacks² dt`. Nothing here
                    // touches the `Plan`: that is the whole point of a
                    // snapshot, and it is what makes this refold (driven by
                    // a phase boundary or some OTHER buff) leave a snapshot
                    // DoT's rate exactly where it was.
                    self.snapshot_total(bi)
                } else {
                    // × stack count: k independent instances of a LIVE DoT
                    // tick the same re-evaluated rate k times over.
                    let val = self.eval_objective(tick.objective, None)?;
                    val * self.buffs[bi].stacks() as f64
                };
                let mark = tick.per.map(|ri| self.resource_integral_now(ri, now));
                if self.buffs[bi].hit.is_some() {
                    self.read_tick_sample(bi)?;
                }
                let b = &mut self.buffs[bi];
                b.tick_rate = rate;
                b.tick_last_eval = now;
                if let Some(i) = mark {
                    b.tick_amount_mark = i;
                }
            }
        }
        // An EV expected buff's live DoT ticks `rate × P` (`sim::compile`
        // forbids a snapshot one). P = 0 ticks nothing and evaluates
        // nothing, as an inactive discrete buff does. Empty in MC.
        for k in 0..self.expected_list.len() {
            let bi = self.expected_list[k];
            if let Some(tick) = self.sim_plan.buffs[bi].tick_objective {
                debug_assert!(!tick.snapshot, "rejected by sim::compile");
                let p = self.buffs[bi].p;
                let rate = if p == 0.0 {
                    0.0
                } else {
                    self.eval_objective(tick.objective, None)? * p
                };
                let mark = tick.per.map(|ri| self.resource_integral_now(ri, now));
                let b = &mut self.buffs[bi];
                b.tick_rate = rate;
                b.tick_last_eval = now;
                if let Some(i) = mark {
                    b.tick_amount_mark = i;
                }
            }
        }
        Ok(())
    }

    /// Read sampled buff `bi`'s `interval`, `crit_chance`,
    /// `crit_multiplier` and `count` NOW (MC only, at a refold of its tick
    /// rate) and reweight its current interval against them
    /// ([`crate::simdef::TickSample`]). The slot array is restored
    /// afterwards, so whatever the caller filled it with for its own
    /// reads is still there: this read is invisible to everything else.
    fn read_tick_sample(&mut self, bi: usize) -> Result<(), PlanError> {
        let now = self.time;
        let smp = self.sim_plan.buffs[bi]
            .tick_sample
            .as_ref()
            .expect("a hit clock exists only for a sampled buff");
        self.scratch
            .saved_slots
            .copy_from_slice(&self.scratch.slots);
        self.refresh_time_varying_slots();
        let fill = smp.interval.reads_objectives()
            || smp.crit_chance.reads_objectives()
            || smp.crit_multiplier.reads_objectives()
            || smp
                .count
                .as_ref()
                .is_some_and(CompiledValue::reads_objectives);
        let read = (|| {
            if fill {
                self.fill_objective_slots(ObjectiveWorld::Plain, "at a sampled tick's refold")?;
            }
            let name = &self.sim_plan.buffs[bi].name;
            let interval = self.eval_quantity(&smp.interval, || {
                format!("buff `{name}` tick_objective sample interval (t={now})")
            })?;
            let chance = self.eval_stat(&smp.crit_chance, || {
                format!("buff `{name}` tick_objective sample crit_chance (t={now})")
            })?;
            let multiplier = self.eval_quantity(&smp.crit_multiplier, || {
                format!("buff `{name}` tick_objective sample crit_multiplier (t={now})")
            })?;
            if interval <= 0.0 || multiplier <= 0.0 {
                return Err(PlanError {
                    what: format!(
                        "buff `{name}` tick_objective sample: interval and crit_multiplier \
                         must be > 0 (t={now}), got interval {interval}, crit_multiplier \
                         {multiplier}"
                    ),
                });
            }
            let count = match &smp.count {
                None => None,
                Some(v) => {
                    let n = self.eval_stat(v, || {
                        format!("buff `{name}` tick_objective sample count (t={now})")
                    })?;
                    let whole = n.round();
                    if !(1.0..=PER_HIT_ROLL_LIMIT).contains(&whole)
                        || (n - whole).abs() > HITS_WHOLE_EPSILON
                    {
                        return Err(PlanError {
                            what: format!(
                                "buff `{name}` tick_objective sample: count must be a whole \
                                 number from 1 to {PER_HIT_ROLL_LIMIT} (t={now}), got {n}"
                            ),
                        });
                    }
                    Some(whole as usize)
                }
            };
            Ok((interval, chance.clamp(0.0, 1.0), multiplier, count))
        })();
        let SimScratch {
            slots, saved_slots, ..
        } = &mut self.scratch;
        slots.copy_from_slice(saved_slots);
        let (interval, chance, multiplier, count) = read?;
        let hit = self.buffs[bi].hit.as_mut().expect("checked by the caller");
        hit.interval = interval;
        hit.chance = chance;
        hit.multiplier = multiplier;
        if let Some(n) = count {
            hit.set_count(n);
        }
        hit.weight = hits_weight(&hit.us, chance, multiplier);
        Ok(())
    }

    /// Evaluate the `Plan` objective at index `obj` — the one place a
    /// tick objective is read, so a live rate and a freshly-captured
    /// snapshot rate are always sampled the same way.
    ///
    /// `world` is the world to evaluate against. `None` means the LIVE
    /// one — the current effective build (base + every live buff's
    /// contributions) against the current effective phase; `Some(w)`
    /// evaluates against the snapshot's build AND phase instead (P8c: one
    /// world per measured cast, both halves from the same instant).
    ///
    /// Which caller passes which is a deliberate SPLIT (P7d for the
    /// build, P8c for the phase):
    ///
    /// - a LIVE tick rate's refold ([`Sim::refresh_after_change`]) passes
    ///   `None` — no cast is in the picture at all; it is the ambient
    ///   rate, by definition.
    /// - an action-effects ([`crate::simdef::ActionDef::effects`])
    ///   application passes `Some(the completing cast's snapshot)` — the
    ///   hit's overlaid build (or the plain effective build for a UTILITY
    ///   action) and the phase of the measured instant, so an ailment
    ///   inherits the magnitude of the hit that applied it and no list
    ///   entry's condition leaks into a later entry's capture.
    /// - a PROC application passes `None`, deliberately UNCHANGED in P7d
    ///   AND P8c: a proc-applied capture reads the live ambient world at
    ///   the fire — sequential across a proc's own effects list, per the
    ///   P8b rule. Switching it is a behavior change with its own numbers
    ///   (it is load-bearing for the P7c-T2 snapshot pins), not a cleanup
    ///   — and a proc has no single cast whose magnitude it obviously
    ///   inherits in the first place (an `on_cast` proc fires from
    ///   utility actions with no damage at all).
    ///
    /// The split is pinned as its own control by
    /// `an_action_applied_snapshot_captures_the_overlay_and_a_proc_applied_one_does_not`,
    /// and the phase half by
    /// `a_same_list_snapshot_capture_reads_one_frozen_world`.
    ///
    /// EV-blended in BOTH modes: this calls `Plan::evaluate_phase`, never
    /// `evaluate_phase_sampled`, so a rate captured during a Monte Carlo
    /// run is the branch-blended expectation, not a sampled branch. That
    /// is inherited from 0.2.0's DoT integration (a tick is a continuous
    /// rate, not an event to sample), and it is WHY the modes agree so
    /// tightly on snapshot-DoT totals: they differ in WHEN instances are
    /// applied, never in what each captures. "Fixing" it would put an RNG
    /// draw on the buff-application path and break same-seed determinism
    /// against every pin in this file.
    fn eval_objective(
        &mut self,
        obj: usize,
        world: Option<&WorldSnapshot>,
    ) -> Result<f64, PlanError> {
        // `plan`, `effective_*` and `scratch` are DISJOINT fields of
        // `self`, which is why none of this needs a clone.
        let (build, phase) = match world {
            Some(w) => (&w.build, &w.phase),
            None => (&self.effective_damage_build, &self.effective_phase),
        };
        let objs = self
            .plan
            .evaluate_phase(build, phase, &mut self.scratch.eval)?;
        Ok(objs[obj])
    }

    /// Σ of `bi`'s live instances' captured rates — a SNAPSHOT buff's total
    /// tick rate. `0.0` when inactive, and meaningless (never read) for a
    /// buff whose `tick_objective` is live.
    fn snapshot_total(&self, bi: usize) -> f64 {
        self.buffs[bi]
            .instances
            .iter()
            .map(|i| i.snapshot_rate)
            .sum()
    }

    /// ONE application of `bi`: pay-free, instantaneous, and collapsed
    /// into the instance list by the buff's
    /// [`crate::simdef::ReapplyPolicy`]:
    ///
    /// - `refresh` — one instance, its expiry reset. rtce 0.2.0's binary
    ///   buff, and the path every existing pin exercises.
    /// - `add_refresh_all` — push (up to `max_stacks`; AT the cap no new
    ///   instance is added), then reset EVERY instance's expiry to
    ///   `now + duration`: one shared clock, so the whole stack falls off
    ///   together.
    /// - `add_independent` — push an instance with its own expiry; at
    ///   `max_stacks` the earliest-expiring one is evicted first.
    /// - `add_async` — as `add_independent`, with the cap on the LIVE
    ///   count (`instances − spent`, see [`BuffRt::stacks`]); its spends
    ///   live in [`Sim::remove_stack`] and its zero-count cleanup in
    ///   [`Sim::handle_buff_expire`].
    /// - `strongest` — replace the single incumbent, but ONLY if the
    ///   incoming instance's snapshot rate is strictly higher. A losing
    ///   application is discarded whole: it moves neither the rate nor the
    ///   expiry. (`sim::compile` guarantees such a buff has a snapshot
    ///   `tick_objective` and `max_stacks == 1`.)
    ///
    /// No policy ever closes the active span: `activated_at` is set only
    /// on the 0→1 transition, and only a drop to ZERO instances (in
    /// [`Sim::handle_buff_expire`]) closes it. The flush/refold
    /// transaction runs when the instance COUNT moves — that is what the
    /// effective fold and the condition integrators read — and, for a
    /// SNAPSHOT `tick_objective` only, also when the instance SET moves
    /// under a standing count (a `refresh` re-capture, an
    /// `add_independent` eviction at the cap, a `strongest` replacement),
    /// since that moves the summed tick rate. A `refresh` of an
    /// already-active buff with no snapshot tick therefore still does no
    /// work at all beyond resetting its expiry.
    ///
    /// The buff's `duration` is evaluated HERE — at the application
    /// instant — and SNAPSHOTTED onto the instance this call starts (or,
    /// for `refresh`/`add_refresh_all`, onto the window(s) it resets):
    /// nothing later reads the field again for it, so a stat/phase change
    /// afterwards cannot retroactively move an expiry already on the heap.
    ///
    /// A snapshot `tick_objective`'s RATE is captured at the same instant,
    /// in the same way, against the same state — and, unlike the expiry,
    /// is never moved by any later application: `add_refresh_all` pushes
    /// an existing instance's expiry out while leaving the rate it
    /// captured alone (pinned by
    /// `add_refresh_all_moves_the_expiry_but_never_the_snapshot_rate`).
    ///
    /// It is evaluated against the LIVE state at that instant, whatever
    /// that state happens to be — there is no special-casing, and in
    /// particular no attempt to un-fold this buff's own effects. That
    /// means the two application paths legitimately see DIFFERENT worlds:
    ///
    /// - **First application** (buff inactive): `buff.<self>` reads `0`,
    ///   `buff_remaining.<self>` reads `0`, and any condition this buff
    ///   drives reads its non-buff value. The expression sees the world
    ///   the buff is landing on.
    /// - **Reapplication** (buff already active): the existing instances
    ///   are still fully in force, so `buff.<self>` reads `1`,
    ///   `stacks.<self>` the count BEFORE this application, any condition
    ///   this buff drives reads its BUFF-DRIVEN value, and
    ///   `buff_remaining.<self>` the longest remaining of the windows
    ///   about to be replaced or joined (the OLD expiries — nothing is
    ///   committed until after this).
    ///
    /// The refresh reading is the deliberate one, not an accident of
    /// ordering: it is what makes pandemic-style refreshes expressible as
    /// data — `"min(12, buff_remaining.x + 8)"` extends a window by 8s up
    /// to a 12s cap — which a duration blind to its own window could not
    /// express. Bucket CONTRIBUTIONS are never visible either way: buckets
    /// are not in the sim symbol space at all.
    ///
    /// Both paths are pinned by
    /// `expr_duration_reads_the_live_state_on_both_application_paths`.
    ///
    /// `world` is forwarded verbatim to [`Sim::eval_objective`] for a
    /// SNAPSHOT capture, and is unused for everything else. `None` — the
    /// live effective build and phase — is what every PROC application
    /// passes and what rtce 0.2.0 always did; `Some(snapshot)` is what an
    /// action-effects ([`crate::simdef::ActionDef::effects`]) application
    /// passes, so an ailment inherits the ONE world its cast measured
    /// (P8c): the hit's build overlay and the phase of the measured
    /// instant together (see [`Sim::apply_action_buffs`]). It
    /// deliberately does NOT reach `duration`, which reads sim STATE
    /// through the slot array rather than a build, and is therefore live
    /// and sequential on both paths — the P8c scope boundary.
    ///
    /// `seen`: a proc firing whose [`crate::simdef::ProcDef::seen`]
    /// held applies it ([`Sim::run_proc_effects`]); read only by
    /// [`Sim::react_gain`].
    fn apply_buff(
        &mut self,
        bi: usize,
        world: Option<&WorldSnapshot>,
        seen: bool,
    ) -> Result<(), PlanError> {
        let duration = self.eval_buff_duration(bi)?;
        self.apply_buff_for(bi, world, duration, seen)
    }

    /// [`Sim::apply_buff`] with the window's `duration` already
    /// evaluated — a bank's first deposit ([`Sim::bank_deposit`]) passes
    /// its window rounded up to the tick grid. A bank buff schedules no
    /// `BuffExpire`: its last tick ends it ([`Sim::bank_tick`]).
    fn apply_buff_for(
        &mut self,
        bi: usize,
        world: Option<&WorldSnapshot>,
        duration: f64,
        seen: bool,
    ) -> Result<(), PlanError> {
        let now = self.time;
        if self.ev_expected[bi] {
            // An EV `ev_uptime: expected` buff on an ACTION path (the
            // proc path never reaches here — `run_proc_effects` skips
            // it): a guaranteed application, logged as a q = 1 roll in
            // place of the instance logic. Nothing below applies to it
            // (no instances, no snapshot rate: `sim::compile` rejects a
            // snapshot tick on such a buff).
            self.seq += 1;
            let seq = self.seq;
            return self.log_expected(bi, 1.0, duration, seq);
        }
        let expire_at = now + duration;

        // The incoming instance's SNAPSHOT rate, captured here — at the
        // same instant, and against the same live state, as `duration`
        // above (see this method's docs for what "live state" means on
        // each application path; in particular, on a REAPPLICATION the
        // buff's own currently-live instances are still folded in, so a
        // poison whose contributions feed its own tick objective captures
        // a rate that includes its outgoing stacks).
        //
        // `0.0` for a live tick objective and for a buff that does not
        // tick at all: `snapshot_rate` is only ever READ through
        // `Sim::snapshot_total`, which only a snapshot buff reaches.
        let tick = self.sim_plan.buffs[bi].tick_objective;
        let snapshot = tick.is_some_and(|t| t.snapshot);
        let incoming_rate = match tick {
            Some(t) if t.snapshot => self.eval_objective(t.objective, world)?,
            _ => 0.0,
        };
        self.buffs[bi].applications += 1;

        let policy = self.sim_plan.buffs[bi].on_reapply;
        let max_stacks = self.sim_plan.buffs[bi].max_stacks;
        let before = self.buffs[bi].stacks();
        // `strongest`'s whole decision, taken BEFORE anything mutates:
        // the incoming instance lands only if it is STRICTLY stronger than
        // the incumbent (a tie leaves the incumbent alone — an equal
        // reapplication is not an improvement). Meaningless for the other
        // policies, which never consult it.
        //
        // `sim::compile` guarantees a `strongest` buff has `max_stacks ==
        // 1` and a snapshot `tick_objective`, so `first()` IS the
        // incumbent and `incoming_rate` is a real captured rate.
        let strongest_wins = match self.buffs[bi].instances.first() {
            None => true,
            Some(incumbent) => incoming_rate > incumbent.snapshot_rate,
        };
        // Two SEPARATE questions, deliberately not one flag:
        //
        // `at_cap` is a property of the instance list, and it is what the
        // stacking arms below branch on — "room for another" vs "make
        // room". `max_stacks == 0` is unbounded, so never at the cap.
        let at_cap = max_stacks != 0 && before >= max_stacks as usize;
        // `count_changes` is the FOLD GATE: whether the live count
        // ([`BuffRt::stacks`]) itself moves, which is the only thing the
        // effective fold, the condition integrators and the tick rate
        // care about. It has to be decided BEFORE the mutation because
        // the transaction brackets it (flush the old count's elapsed seconds → mutate → refold at
        // the new one), and when it is false the whole transaction is
        // skipped — that is the 0.2.0 refresh path, byte for byte.
        //
        // The two are NOT the same question: `add_independent` at the cap
        // changes the instance SET (one evicted, one pushed) while the
        // COUNT stands still. The `debug_assert` after the match keeps
        // this prediction honest against what the arms actually did.
        let count_changes = match policy {
            ReapplyPolicy::Refresh => before != 1,
            ReapplyPolicy::AddRefreshAll
            | ReapplyPolicy::AddIndependent
            | ReapplyPolicy::AddAsync => !at_cap,
            // A replacement: the count moves only on the FIRST application.
            ReapplyPolicy::Strongest => before == 0,
        };
        // A SNAPSHOT buff has a second way for its total tick rate to move:
        // the instance SET can change under a standing COUNT, and the two
        // instances swapped will not in general carry the same captured
        // rate. A live buff cannot hit this — its rate is a function of the
        // count and the world, both of which the gate above already covers
        // — so this is `false` for every 0.2.0 config, and the refresh path
        // stays byte-for-byte what it was.
        let snapshot_set_changes = snapshot
            && match policy {
                // The one instance is REPLACED, so it re-captures.
                ReapplyPolicy::Refresh => before == 1,
                // At the cap nothing is added or removed — only expiries
                // move, and an expiry never moves a captured rate.
                ReapplyPolicy::AddRefreshAll => false,
                // At the cap: evict one, push one.
                // (`sim::compile` rejects a snapshot `add_async`.)
                ReapplyPolicy::AddIndependent | ReapplyPolicy::AddAsync => at_cap,
                // A winner replaces; a loser changes nothing at all.
                ReapplyPolicy::Strongest => before == 1 && strongest_wins,
            };
        // The flush/refold transaction runs when EITHER can move the
        // effective state. `count_changes` alone still decides what the
        // `debug_assert`s below check, because it alone is a statement
        // about the count.
        let transaction = count_changes || snapshot_set_changes;
        if transaction {
            self.flush_before_change();
        }
        self.flush_stacks(bi);
        self.buffs[bi].generation += 1;
        let generation = self.buffs[bi].generation;

        let fresh = BuffInstance {
            expire_at,
            snapshot_rate: incoming_rate,
        };
        match policy {
            // One instance, its expiry reset — the binary buff.
            ReapplyPolicy::Refresh => {
                self.buffs[bi].instances.clear();
                self.buffs[bi].instances.push(fresh);
            }
            // Count +1 up to the cap, then ONE shared clock: every
            // instance's expiry is reset, including at the cap (where no
            // new instance is added but the stack still refreshes).
            ReapplyPolicy::AddRefreshAll => {
                if !at_cap {
                    self.buffs[bi].instances.push(fresh);
                }
                for inst in self.buffs[bi].instances.iter_mut() {
                    inst.expire_at = expire_at;
                }
            }
            // Own clock per instance; at the cap the EARLIEST-EXPIRING
            // instance is evicted (ties: the oldest of them, by
            // application order) to make room.
            // `add_async` shares the arm: the cap is on its LIVE count
            // (`before` is `instances − spent`), and spends are not
            // attached to instances, so the victim is simply the
            // earliest timer, spent or not. Never empties the live count:
            // at the cap it is >= 1, and one push follows one eviction.
            ReapplyPolicy::AddIndependent | ReapplyPolicy::AddAsync => {
                if at_cap {
                    let (victim, _) = self.earliest_expiry(bi).expect(
                        "at the cap, so at least one instance is live \
                         (max_stacks 0 is unbounded and never reaches here)",
                    );
                    self.buffs[bi].instances.remove(victim);
                }
                self.buffs[bi].instances.push(fresh);
            }
            // The incumbent is REPLACED — window and all — only by a
            // strictly stronger application. A LOSING application leaves
            // the instance list untouched: not the rate, and NOT the
            // expiry. That is the mechanic (a weak reapplication cannot
            // extend a strong ailment), and it is what separates
            // `strongest` from "replace but keep the higher rate".
            //
            // It still takes the uniform tail below — generation bump and
            // reschedule — which lands the replacement `BuffExpire` at the
            // same INSTANT the cancelled one held, since the earliest
            // expiry did not move. Not literally a no-op: the new event
            // carries a higher `seq`, so it sorts after anything else
            // already queued at that instant. That property is
            // `add_independent`'s too and predates this task; no fixture
            // distinguishes it, and `strongest` does not make it newly
            // reachable.
            ReapplyPolicy::Strongest => {
                if strongest_wins {
                    self.buffs[bi].instances.clear();
                    self.buffs[bi].instances.push(fresh);
                }
            }
        }
        // The fold gate is a PREDICTION made before the mutation; these
        // keep it honest, so a future policy that forgets to update one
        // of the two halves trips here instead of silently leaving the
        // effective fold stale (a divergence nothing else would catch).
        debug_assert_eq!(
            count_changes,
            before != self.buffs[bi].stacks(),
            "the fold gate must predict the actual count movement"
        );
        debug_assert!(
            before != 0 || count_changes,
            "a 0→n application must refold: it is what puts `bi` into \
             `active_buff_set`"
        );
        // The snapshot half of the same honesty check: when the
        // transaction is SKIPPED, the buff's total tick rate must be
        // exactly what the last refold left in `tick_rate` — otherwise the
        // integrator would keep billing a rate the instance list no longer
        // supports, silently. (Only meaningful while active, and `before ==
        // 0` always runs the transaction.)
        //
        // The comparison is EXACT `f64` equality on purpose: a skipped
        // transaction means the same `f64`s summed in the same order, so
        // anything but bit equality is a real change — including a policy
        // that REORDERS `instances` without changing membership, which
        // moves the sum's rounding and which no other check would catch.
        debug_assert!(
            transaction || !snapshot || self.snapshot_total(bi) == self.buffs[bi].tick_rate,
            "a snapshot buff's total tick rate moved without a refold"
        );
        if self.buffs[bi].stacks() > before {
            self.react_gain(bi, before, seen)?;
        }

        if before == 0 {
            self.buffs[bi].activated_at = now;
            self.active_buff_set.push(bi);
            self.active_buff_set.sort_unstable();
            // A sampled tick's clock starts with the buff, on a fresh
            // roll; the refold below reads its interval and weights it.
            if let Some(hit) = self.buffs[bi].hit.as_mut() {
                hit.start_interval();
            }
        }
        // One pending expiry per buff, at the EARLIEST live expiry — the
        // generation bumped above cancels whatever was pending before.
        let (_, next) = self
            .earliest_expiry(bi)
            .expect("an application always leaves at least one instance");
        if self.trace.is_some() {
            let change = if policy == ReapplyPolicy::Strongest && !strongest_wins {
                BuffChange::ApplicationIgnored
            } else {
                BuffChange::Applied
            };
            self.trace_buff(bi, change, Some(next), self.traced_cast_id());
        }
        if transaction {
            // The instances are committed BEFORE the refold, so anything
            // the refold evaluates (a resource `max`/`regen_per_sec`,
            // notably) sees `buff.<this>`/`stacks.<this>` and a
            // `buff_remaining.<this>` that agree with each other, rather
            // than a half-applied window.
            self.refresh_after_change()?;
        }
        // A periodic buff's tick clock starts with its window (0 → 1),
        // its period read against the world that now has it up.
        if before == 0 && self.sim_plan.buffs[bi].periodic.is_some() {
            self.schedule_periodic_tick(bi)?;
        }
        if self.sim_plan.buffs[bi].bank.is_some() {
            return Ok(());
        }
        self.schedule(
            next,
            Event::BuffExpire {
                buff: bi,
                generation,
            },
        )?;
        Ok(())
    }

    /// Deposit `amount` into bank buff `bi` now — see
    /// [`crate::simdef::BankDef`] for the rule this implements. `action`
    /// names the depositor in the fail-closed message.
    fn bank_deposit(&mut self, bi: usize, amount: f64, action: usize) -> Result<(), PlanError> {
        if !(amount.is_finite() && amount >= 0.0) {
            return Err(PlanError {
                what: format!(
                    "buff `{}`: bank deposit from action `{}` must be finite and >= 0, got {amount}",
                    self.sim_plan.buffs[bi].name, self.sim_plan.actions[action].name
                ),
            });
        }
        if amount == 0.0 {
            return Ok(());
        }
        let period = self.sim_plan.buffs[bi]
            .bank
            .expect("bank_deposit is only called for a bank buff")
            .period;
        let now = self.time;
        let duration = self.eval_buff_duration(bi)?;
        // The tick index at or after `t` on the clock anchored at
        // `anchor`; the epsilon keeps a `t` ON the grid from rounding up
        // past it through float noise.
        let grid = |anchor: f64, t: f64| ((t - anchor) / period - 1e-9).ceil().max(1.0) as u64;
        if self.buffs[bi].instances.is_empty() {
            let last = grid(now, now + duration);
            let b = &mut self.buffs[bi];
            b.bank = amount;
            b.bank_anchor = now;
            b.bank_next = 1;
            b.bank_last = last;
            self.apply_buff_for(bi, None, last as f64 * period, false)?;
            let generation = self.buffs[bi].generation;
            self.schedule(
                now + period,
                Event::BankTick {
                    buff: bi,
                    generation,
                },
            )?;
        } else {
            let b = &mut self.buffs[bi];
            b.bank += amount;
            b.bank_last = b.bank_last.max(grid(b.bank_anchor, now + duration));
            let end = b.bank_anchor + b.bank_last as f64 * period;
            b.instances[0].expire_at = end;
            b.applications += 1;
            if self.trace.is_some() {
                self.trace_buff(bi, BuffChange::Applied, Some(end), self.traced_cast_id());
            }
        }
        Ok(())
    }

    /// Bank buff `bi`'s scheduled tick: pay `bank / n` (`n` = ticks left,
    /// this one included), and on the window's last tick end the buff.
    /// Stale (a no-op) if the window it belonged to has ended.
    fn bank_tick(&mut self, bi: usize, generation: u64) -> Result<(), PlanError> {
        if self.buffs[bi].instances.is_empty() || self.buffs[bi].generation != generation {
            return Ok(());
        }
        let now = self.time;
        let period = self.sim_plan.buffs[bi]
            .bank
            .expect("only a bank buff schedules a BankTick")
            .period;
        let b = &mut self.buffs[bi];
        let k = b.bank_next;
        let n = b.bank_last - k + 1;
        let paid = if n == 1 { b.bank } else { b.bank / n as f64 };
        b.bank -= paid;
        b.damage += paid;
        b.bank_next += 1;
        self.total_damage += paid;
        self.phase_damage[self.current_phase] += paid;
        self.gather_credit(Source::Buff(bi), paid);
        if self.trace.is_some() && paid != 0.0 {
            self.emit(SimEventKind::BuffDamage {
                buff: &self.sim_plan.buffs[bi].name,
                since: now - period,
                damage: paid,
            });
        }
        if n == 1 {
            // The window closes on its last tick — the expiry sweep's
            // transaction, by hand (no `BuffExpire` was scheduled).
            self.flush_before_change();
            self.flush_stacks(bi);
            let b = &mut self.buffs[bi];
            b.bank = 0.0;
            b.instances.clear();
            b.active_seconds += now - b.activated_at;
            b.generation += 1;
            self.active_buff_set.retain(|&x| x != bi);
            self.trace_buff(bi, BuffChange::Expired, None, None);
            return self.refresh_after_change();
        }
        let next = self.buffs[bi].bank_anchor + self.buffs[bi].bank_next as f64 * period;
        self.schedule(
            next,
            Event::BankTick {
                buff: bi,
                generation,
            },
        )
    }

    /// Evaluate buff `bi`'s `duration` NOW, against the live slot array —
    /// the one evaluation both a discrete application ([`Sim::apply_buff`])
    /// and an expected-uptime roll ([`Sim::roll_procs_ev`]) use, so the
    /// two read D identically. Fail-closed on a negative/non-finite value.
    fn eval_buff_duration(&mut self, bi: usize) -> Result<f64, PlanError> {
        let now = self.time;
        self.refresh_time_varying_slots();
        if self.sim_plan.buffs[bi].duration.reads_objectives() {
            self.fill_objective_slots(ObjectiveWorld::Plain, "at buff application")?;
        }
        self.eval_quantity(&self.sim_plan.buffs[bi].duration, || {
            format!(
                "buff `{}` duration at application (t={now})",
                self.sim_plan.buffs[bi].name
            )
        })
    }

    /// Log one roll of EV `ev_uptime: expected` buff `bi`: probability
    /// `q` (clamped to `[0, 1]` — float error in [`q_of`] can land a
    /// hair outside) that this cast event applies it, covering `duration`
    /// seconds from now. `seq` is the one the caller consumed AT THE ROLL
    /// — the first contributing proc's roll in the cast-event block
    /// ([`Sim::add_expected_roll`]), or the application itself on the
    /// action path — so it orders against whatever else that block
    /// schedules as a discrete application at that roll would. It is
    /// stored on the entry, and the eventual age-out carries it. Then P
    /// moves under the usual transaction ([`Sim::set_expected_p`]) and
    /// the age-out is rescheduled if the log's earliest entry changed.
    /// Counts as one `applications` (the report's documented reading).
    fn log_expected(
        &mut self,
        bi: usize,
        q: f64,
        duration: f64,
        seq: u64,
    ) -> Result<(), PlanError> {
        debug_assert!(
            self.ev_expected[bi],
            "only an EV expected buff has a roll log"
        );
        let q = q.clamp(0.0, 1.0);
        let t_end = self.time + duration;
        self.buffs[bi].applications += 1;
        self.buffs[bi].log.push(t_end, q, seq);
        self.set_expected_p(bi, Some((q, t_end)))?;
        #[cfg(test)]
        self.p_after_roll.push((self.time, self.buffs[bi].p));
        self.reschedule_age_out(bi)
    }

    /// Recompute `bi`'s cached P: the total weight still in its log.
    /// Entries leave ONLY through [`Sim::handle_expected_age_out`], so
    /// one ending at this very instant still counts until its age-out
    /// pops — the discrete twin's instance is likewise live until its
    /// `BuffExpire` pops, which a coincident `CastComplete` precedes
    /// under `completions_first`. (Filtering by `t_end > now` here would
    /// drop it early, at exactly that coincident instant.) A changed value
    /// goes through the state-change transaction (flush the OLD P's
    /// elapsed span → set → refold), exactly as a discrete application
    /// or expiry would; an unchanged one skips it, as a discrete
    /// `refresh` that moves no count does. (Dropping a zero-weight entry
    /// leaves the sum bit-identical, so q = 1 refreshes stay
    /// transaction-free like their discrete twins.)
    fn set_expected_p(&mut self, bi: usize, roll: Option<(f64, f64)>) -> Result<(), PlanError> {
        let p = self.buffs[bi].log.live_weight().clamp(0.0, 1.0);
        let changed = p != self.buffs[bi].p;
        if changed {
            self.flush_before_change();
            self.buffs[bi].p = p;
        }
        if self.trace.is_some() {
            let (roll_chance, roll_expires_at, cast_id) = match roll {
                Some((chance, end)) => (Some(chance), Some(end), self.traced_cast_id()),
                None => (None, None, None),
            };
            self.emit(SimEventKind::ExpectedBuffChanged {
                buff: &self.sim_plan.buffs[bi].name,
                probability: p,
                roll_chance,
                roll_expires_at,
                cast_id,
            });
        }
        if changed {
            self.refresh_after_change()?;
        }
        Ok(())
    }

    /// Keep exactly one live [`Event::ExpectedAgeOut`] for `bi`, at its
    /// log's earliest `t_end`, carrying THAT entry's stored seq. Pushes
    /// nothing when the live one already targets it (a roll that does
    /// not shorten the head) or the log is empty.
    fn reschedule_age_out(&mut self, bi: usize) -> Result<(), PlanError> {
        let next = self.buffs[bi].log.next_age_out();
        if next == self.buffs[bi].age_scheduled {
            return Ok(());
        }
        self.buffs[bi].age_scheduled = next;
        let Some((t_end, seq)) = next else {
            return Ok(());
        };
        self.buffs[bi].age_generation += 1;
        let generation = self.buffs[bi].age_generation;
        #[cfg(test)]
        {
            self.age_outs_scheduled += 1;
        }
        self.schedule_with_seq(
            t_end,
            Event::ExpectedAgeOut {
                buff: bi,
                generation,
            },
            seq,
        )
    }

    /// The age-out sweep for expected buff `bi`: drop EVERY entry with
    /// `t_end <= now` in one call (so entries ending together drain
    /// once), move P under the transaction, and reschedule at the next
    /// earliest entry with its stored seq. A stale `generation` no-ops.
    fn handle_expected_age_out(&mut self, bi: usize, generation: u64) -> Result<(), PlanError> {
        if self.buffs[bi].age_generation != generation {
            return Ok(()); // superseded by a reschedule since.
        }
        #[cfg(test)]
        {
            self.age_outs_handled += 1;
        }
        self.buffs[bi].age_scheduled = None;
        let now = self.time;
        self.buffs[bi].log.drop_expired(now);
        self.set_expected_p(bi, None)?;
        self.reschedule_age_out(bi)
    }

    /// Run `action`'s compiled effects list — every buff it names in
    /// [`crate::simdef::ActionDef::effects`] (or the
    /// [`crate::simdef::ActionDef::apply_buff`] sugar, which desugars to
    /// the same compiled list) — in LIST order, at this cast's completion
    /// instant. The first-class replacement for the `icd == cooldown`
    /// proc trick a 0.2.0 config needed to get a buff out of ONE specific
    /// action. Only `ApplyBuff` entries can occur here: `sim::compile`
    /// rejects a `cast_action` effect on an action (recursion — the
    /// A→B→A chain the free-cast guard exists to close), which is also
    /// why a FREE cast running this list still cannot recurse.
    ///
    /// # Where this sits in the completion instant
    ///
    /// Called by [`Sim::complete_cast`] (and [`Sim::free_cast`]) AFTER the
    /// cast's damage has been measured and credited, and BEFORE any of
    /// this cast's proc rolls. Both halves are deliberate:
    ///
    /// - The applying cast does not benefit from the buff it applies —
    ///   the same rule [`Sim::capture_world`] already states for procs.
    /// - A proc rolled by this cast SEES the buff (`buff.<applied>` reads
    ///   `1` in its `chance`). Intrinsic effects of the action resolve
    ///   before effects TRIGGERED by it, which also means the whole list
    ///   precedes the whole proc batch — an action-applied buff and a
    ///   proc-applied one never interleave, whatever the procs' name
    ///   order.
    ///
    /// Both are pinned, by
    /// `an_action_applied_buff_does_not_amplify_the_cast_that_applied_it`
    /// and `a_procs_chance_sees_the_buff_the_same_cast_applied`.
    ///
    /// # The world a snapshot capture reads: ONE, the cast's own (P8c)
    ///
    /// `world` is the cast's [`WorldSnapshot`], captured at the action's
    /// resolved [`Measure`] instant by [`Sim::capture_world`] — the
    /// hit's `damage.stats` overlay folded onto the effective build (or
    /// the plain effective build for a UTILITY action, which runs no
    /// damage query), together with the effective PHASE of that same
    /// instant. It matters only to a SNAPSHOT `tick_objective`: a PoE2
    /// ailment takes the magnitude of the hit that applied it, so an
    /// action-applied capture reads the hit's world rather than the
    /// ambient one. (The PROC path is deliberately left on the live
    /// ambient world — see [`Sim::eval_objective`].)
    ///
    /// Capturing ONCE, before the list runs, is the whole point: every
    /// entry in one list, on either action path (damaging or utility),
    /// captures against the SAME world. Left live, a list's second entry
    /// would see the first entry's `contributions` and driven conditions,
    /// so the same list would mean different things depending on entry
    /// order — the 0.3.0 400-vs-800 incoherence, where the build was
    /// frozen but the phase was not and a pure reorder of
    /// `["mark", "poison"]` doubled the DoT at identical reported uptime.
    ///
    /// # What the snapshot does NOT freeze
    ///
    /// `Plan` evaluations, and only those. [`Sim::apply_buff`] still
    /// flushes and refolds per entry, and a [`BuffDef::duration`]
    /// expression still reads the LIVE slot array — sim state stays
    /// SEQUENTIAL across the list (`"2 * (1 + stacks.earlier)"` works and
    /// means what it says). Two axes, stated canonically on
    /// [`crate::simdef::ActionDef::effects`]:
    ///
    /// - sim STATE (slot array): sequential — refreshed per entry.
    /// - the measured WORLD (build + phase): frozen — this snapshot.
    ///
    /// Both are pinned:
    /// `apply_buff_applies_the_list_in_order_and_a_repeat_applies_twice`,
    /// `a_snapshot_capture_is_frozen_across_the_list_on_both_action_paths`,
    /// and `a_same_list_snapshot_capture_reads_one_frozen_world` (which
    /// also pins that the two ACTION PATHS agree in both list orders).
    ///
    /// The snapshot was captured only because this list is non-empty (or
    /// the action deals damage), so an action that applies nothing —
    /// every action in every 0.2.0 config — costs exactly the early
    /// return.
    ///
    /// [`Sim::apply_buff`] is self-bracketing (flush → mutate → refold →
    /// reschedule), so this loop is just N applications; nothing here has
    /// to know what any policy does.
    ///
    /// [`BuffDef::duration`]: crate::simdef::BuffDef::duration
    fn apply_action_buffs(
        &mut self,
        action: usize,
        part: Part,
        world: Option<&WorldSnapshot>,
    ) -> Result<(), PlanError> {
        let effects = self.part_effects(action, part);
        if effects.is_empty() {
            return Ok(());
        }
        let world = world.expect(
            "a cast with a non-empty effects list always has a snapshot — \
             capture_world returns Some whenever the list is non-empty",
        );
        for effect in effects {
            match *effect {
                CompiledEffect::ApplyBuff(bi) => self.apply_buff(bi, Some(world), false)?,
                CompiledEffect::RemoveBuff(bi) => self.remove_buff(bi)?,
                CompiledEffect::RemoveStack(bi) => self.remove_stack(bi)?,
                CompiledEffect::ExtendBuff(ei) => self.extend_buff(ei)?,
                // `sim::compile` rejects a `cast_action` effect on an
                // action (an action free-casting an action reopens the
                // A→B→A recursion the free-cast guard closed), so no
                // `SimPlan` it produced can reach this arm — and
                // `compile` is the only constructor of one.
                CompiledEffect::CastAction(_) | CompiledEffect::DelayedCast(_) => {
                    unreachable!("sim::compile rejects free-cast effects on actions")
                }
            }
        }
        Ok(())
    }

    /// End every live instance of `bi` now — the
    /// [`crate::simdef::EffectDef::RemoveBuff`] effect. A no-op when the
    /// buff is not up. Otherwise ONE state change, through the same
    /// transaction an expiry uses (`flush_before_change` → mutate →
    /// `refresh_after_change`), so uptime, stacks, conditions and a live
    /// `tick_objective` all close here. The generation bump stales the
    /// pending `BuffExpire` of the removed window, which is what keeps
    /// the one-live-expiry invariant: nothing is left to schedule.
    ///
    /// `sim::compile` rejects removing an `ev_uptime: expected` buff, so
    /// `bi` is always a discrete (instance-list) buff here.
    fn remove_buff(&mut self, bi: usize) -> Result<(), PlanError> {
        debug_assert!(
            !self.ev_expected[bi],
            "sim::compile rejects removing an `ev_uptime: expected` buff"
        );
        if self.buffs[bi].instances.is_empty() {
            return Ok(());
        }
        let now = self.time;
        self.flush_before_change();
        self.flush_stacks(bi);
        self.buffs[bi].clear_instances();
        self.buffs[bi].active_seconds += now - self.buffs[bi].activated_at;
        self.buffs[bi].generation += 1;
        self.buffs[bi].periodic_generation += 1;
        self.active_buff_set.retain(|&x| x != bi);
        self.gather_payout(bi);
        self.trace_buff(bi, BuffChange::Removed, None, self.traced_cast_id());
        self.refresh_after_change()
    }

    /// End ONE live instance of `bi` now — the
    /// [`crate::simdef::EffectDef::RemoveStack`] effect: the one that
    /// would expire first, the earliest applied on a tie. On the last
    /// instance this IS [`Sim::remove_buff`]. Otherwise one state change
    /// through the same transaction; the generation bump stales the
    /// pending `BuffExpire`, and a fresh one is scheduled at the
    /// survivors' earliest expiry (the one-live-expiry invariant).
    ///
    /// Under [`ReapplyPolicy::AddAsync`] no window ends: the stack is
    /// SPENT (`spent += 1`), every timer keeps running, and the pending
    /// `BuffExpire` stays valid (the instance set did not move). The
    /// last live stack still ends the buff whole via
    /// [`Sim::remove_buff`].
    fn remove_stack(&mut self, bi: usize) -> Result<(), PlanError> {
        debug_assert!(
            !self.ev_expected[bi],
            "sim::compile rejects removing an `ev_uptime: expected` buff"
        );
        if self.buffs[bi].stacks() <= 1 {
            return self.remove_buff(bi);
        }
        if self.sim_plan.buffs[bi].on_reapply == ReapplyPolicy::AddAsync {
            self.flush_before_change();
            self.flush_stacks(bi);
            self.buffs[bi].spent += 1;
            let next = self.earliest_expiry(bi).map(|(_, next)| next);
            self.trace_buff(bi, BuffChange::Removed, next, self.traced_cast_id());
            return self.refresh_after_change();
        }
        let (i, _) = self.earliest_expiry(bi).expect("two or more instances");
        self.flush_before_change();
        self.flush_stacks(bi);
        self.buffs[bi].instances.remove(i);
        self.buffs[bi].generation += 1;
        let generation = self.buffs[bi].generation;
        let (_, next) = self.earliest_expiry(bi).expect("one or more instances");
        self.trace_buff(bi, BuffChange::Removed, Some(next), self.traced_cast_id());
        self.refresh_after_change()?;
        self.schedule(
            next,
            Event::BuffExpire {
                buff: bi,
                generation,
            },
        )
    }

    /// Push every live instance of a buff's expiry out — the
    /// [`crate::simdef::EffectDef::ExtendBuff`] effect at index `ei` of
    /// [`crate::sim::SimPlan::extensions`]. A no-op when the buff is not
    /// up (or the extension is `0`). Otherwise one state change through
    /// the usual transaction: nothing but the expiries moves (stacks,
    /// rates and conditions are unchanged), the generation bump stales
    /// the pending `BuffExpire`, and a fresh one is scheduled at the new
    /// earliest expiry (the one-live-expiry invariant).
    fn extend_buff(&mut self, ei: usize) -> Result<(), PlanError> {
        let x = self.sim_plan.extensions[ei];
        let bi = x.buff;
        debug_assert!(
            !self.ev_expected[bi],
            "sim::compile rejects extending an `ev_uptime: expected` buff"
        );
        if self.buffs[bi].instances.is_empty() || x.by == 0.0 {
            return Ok(());
        }
        self.flush_before_change();
        self.flush_stacks(bi);
        for inst in &mut self.buffs[bi].instances {
            inst.expire_at += x.by;
        }
        self.buffs[bi].generation += 1;
        let generation = self.buffs[bi].generation;
        let (_, next) = self.earliest_expiry(bi).expect("one or more instances");
        self.trace_buff(bi, BuffChange::Extended, Some(next), self.traced_cast_id());
        self.refresh_after_change()?;
        self.schedule(
            next,
            Event::BuffExpire {
                buff: bi,
                generation,
            },
        )
    }

    /// The scheduled expiry sweep for `bi`: drop every instance whose
    /// window has closed at `now`, then reschedule at the new earliest
    /// expiry if any instance survives.
    ///
    /// `generation` is the self-cancel: an application since this event was
    /// scheduled bumped the counter and scheduled its own event, so this
    /// one is stale and no-ops. A reschedule from HERE reuses the SAME
    /// generation — the invariant is "at most one non-stale `BuffExpire`
    /// per buff on the heap, at `min(expire_at)`", and a sweep that leaves
    /// instances behind is still the same generation's sweep.
    fn handle_buff_expire(&mut self, bi: usize, generation: u64) -> Result<(), PlanError> {
        // The generation check is the load-bearing half: an application
        // since this was scheduled bumped it and scheduled its own event.
        // The `is_empty` half is belt-and-braces — the one-event
        // invariant means a matching generation always has instances (the
        // only path to zero is a sweep, which bumps nothing but leaves
        // nothing scheduled either) — kept so a future policy that can
        // empty the list some other way degrades to a no-op rather than
        // to an `expect` on the reschedule.
        if self.buffs[bi].instances.is_empty() || self.buffs[bi].generation != generation {
            return Ok(()); // stale — the instance set changed since.
        }
        let now = self.time;
        let mut expiring = self.buffs[bi]
            .instances
            .iter()
            .filter(|i| i.expire_at <= now)
            .count();
        // The window is closing: a periodic buff pays its partial last
        // tick first, while it is still up. Should that tick re-apply the
        // buff (a new generation, its own expiry scheduled), this sweep
        // is stale; otherwise recount what expires.
        if expiring == self.buffs[bi].instances.len() && self.sim_plan.buffs[bi].periodic.is_some()
        {
            self.periodic_partial_tick(bi)?;
            if self.buffs[bi].instances.is_empty() || self.buffs[bi].generation != generation {
                return Ok(());
            }
            expiring = self.buffs[bi]
                .instances
                .iter()
                .filter(|i| i.expire_at <= now)
                .count();
        }
        if expiring > 0 {
            self.flush_before_change();
            self.flush_stacks(bi);
            // `retain` leaves only instances with `expire_at > now`, so the
            // reschedule below can never land at or before `now` — no
            // same-instant expiry loop is possible.
            self.buffs[bi].instances.retain(|i| i.expire_at > now);
            // `add_async`: the windows left may all be SPENT stacks — a
            // live count of 0 ends the buff whole, clearing their timers
            // and the spent count, so none of them can eat a stack of a
            // later application. (Every other policy keeps `spent == 0`,
            // so this is exactly "nothing survived" for them.)
            if self.buffs[bi].instances.len() <= self.buffs[bi].spent {
                self.buffs[bi].clear_instances();
            }
            if self.buffs[bi].instances.is_empty() {
                self.buffs[bi].active_seconds += now - self.buffs[bi].activated_at;
                self.buffs[bi].periodic_generation += 1;
                self.active_buff_set.retain(|&x| x != bi);
                self.gather_payout(bi);
            }
        }
        let next = self.earliest_expiry(bi).map(|(_, next)| next);
        if expiring > 0 {
            self.trace_buff(bi, BuffChange::Expired, next, None);
            self.refresh_after_change()?;
        }
        if let Some(next) = next {
            self.schedule(
                next,
                Event::BuffExpire {
                    buff: bi,
                    generation,
                },
            )?;
        }
        Ok(())
    }

    /// Add a damage credit to every gather buff that is up and does not
    /// exclude its source ([`crate::simdef::GatherDef`]). A no-op without
    /// gather buffs.
    fn gather_credit(&mut self, source: Source, dmg: f64) {
        for k in 0..self.gather_list.len() {
            let gi = self.gather_list[k];
            if self.buffs[gi].instances.is_empty() {
                continue;
            }
            let g = self.sim_plan.buffs[gi]
                .gather
                .as_ref()
                .expect("gather_list holds gather buffs");
            let excluded = match source {
                Source::Action(ai) => g.exclude_actions[ai],
                Source::Buff(bi) => g.exclude_buffs[bi],
            };
            if !excluded {
                self.buffs[gi].gathered += dmg;
            }
        }
    }

    /// A gather buff just ended (its instances are gone): credit
    /// `fraction × gathered` to it and the totals, as one payout. A
    /// no-op for any other buff.
    fn gather_payout(&mut self, bi: usize) {
        let Some(g) = self.sim_plan.buffs[bi].gather.as_ref() else {
            return;
        };
        let since = self.buffs[bi].activated_at;
        let paid = g.fraction * self.buffs[bi].gathered;
        self.buffs[bi].gathered = 0.0;
        self.buffs[bi].damage += paid;
        self.total_damage += paid;
        self.phase_damage[self.current_phase] += paid;
        if self.trace.is_some() && paid != 0.0 {
            self.emit(SimEventKind::BuffDamage {
                buff: &self.sim_plan.buffs[bi].name,
                since,
                damage: paid,
            });
        }
        self.gather_credit(Source::Buff(bi), paid);
    }

    fn trace_buff(
        &mut self,
        bi: usize,
        change: BuffChange,
        next_expiry: Option<f64>,
        cast_id: Option<u64>,
    ) {
        self.emit(SimEventKind::BuffChanged {
            buff: &self.sim_plan.buffs[bi].name,
            change,
            stacks: self.buffs[bi].stacks(),
            next_expiry,
            cast_id,
        });
    }

    /// Absorb `bi`'s elapsed span into `∫ stacks dt` at the CURRENT stack
    /// count, then restart the span at `now`. Must run BEFORE any
    /// mutation of `bi`'s instance list, so the elapsed seconds are
    /// credited to the count that was actually live during them.
    /// Idempotent: a second call at the same instant absorbs a zero-length
    /// span and adds nothing.
    fn flush_stacks(&mut self, bi: usize) {
        let now = self.time;
        let b = &mut self.buffs[bi];
        b.stack_seconds += (now - b.stack_since) * b.stacks() as f64;
        b.stack_since = now;
    }

    /// `(index, expiry)` of `bi`'s earliest-expiring instance — the next
    /// [`Event::BuffExpire`] time, and the eviction victim at the cap
    /// under [`ReapplyPolicy::AddIndependent`]. Ties resolve to the
    /// oldest by application order (`min_by` keeps the first). `None`
    /// when inactive. ONE scan, so the "earliest" rule is defined in one
    /// place rather than once per caller.
    fn earliest_expiry(&self, bi: usize) -> Option<(usize, f64)> {
        self.buffs[bi]
            .instances
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                a.expire_at
                    .partial_cmp(&b.expire_at)
                    .expect("expiries are finite (see Sim::schedule)")
            })
            .map(|(i, inst)| (i, inst.expire_at))
    }

    /// `bi`'s LONGEST remaining window in seconds — the value
    /// `buff_remaining.<buff>` reads. `0.0` when inactive.
    fn longest_remaining(&self, bi: usize, now: f64) -> f64 {
        self.buffs[bi]
            .instances
            .iter()
            .map(|i| (i.expire_at - now).max(0.0))
            .fold(0.0_f64, f64::max)
    }

    /// Settle `ri`'s continuous linear regen up to `now`, crediting any
    /// time spent pinned at cap into `time_capped`.
    fn settle_resource(&mut self, ri: usize, now: f64) {
        let max = self.resource_max[ri];
        let regen = self.resource_regen[ri];
        let r = &mut self.resources[ri];
        let dt = now - r.last_update;
        if dt > 0.0 {
            if r.tracked {
                r.integral += amount_integral(r.amount, regen, max, dt);
            }
            let projected = r.amount + regen * dt;
            if projected > max {
                if r.amount >= max {
                    r.time_capped += dt;
                } else if regen > 0.0 {
                    let t_reach = (max - r.amount) / regen;
                    r.time_capped += (dt - t_reach).max(0.0);
                }
                r.amount = max;
            } else {
                r.amount = projected;
            }
            r.last_update = now;
        }
    }

    /// `∫ amount dt` from the start of the run to `now` for a TRACKED
    /// resource ([`ResourceRt::tracked`]), without settling it: settling
    /// splits the pool's linear span, which moves its float rounding, so
    /// reading the integral must leave the pool exactly as it was.
    fn resource_integral_now(&self, ri: usize, now: f64) -> f64 {
        let r = &self.resources[ri];
        debug_assert!(r.tracked, "a `per` resource is tracked in Sim::new");
        r.integral
            + amount_integral(
                r.amount,
                self.resource_regen[ri],
                self.resource_max[ri],
                now - r.last_update,
            )
    }

    fn resource_amount_now(&self, ri: usize, now: f64) -> f64 {
        let r = &self.resources[ri];
        let dt = now - r.last_update;
        if dt <= 0.0 {
            return r.amount.min(self.resource_max[ri]);
        }
        (r.amount + self.resource_regen[ri] * dt).min(self.resource_max[ri])
    }

    /// Evaluate one expression-valued sim field
    /// ([`crate::simdef::NumOrExpr`]) that is a QUANTITY — seconds of
    /// duration/cooldown, or an amount of a resource. Fail-closed: the
    /// result must be finite and `>= 0`.
    ///
    /// PRECONDITION: the caller has refreshed the slot array's
    /// time-varying tail for the current instant
    /// ([`Sim::refresh_time_varying_slots`]). A stale tail is SILENT —
    /// wrong numbers, no panic — so debug builds assert it.
    fn eval_quantity(
        &self,
        value: &CompiledValue,
        what: impl FnOnce() -> String,
    ) -> Result<f64, PlanError> {
        self.eval_field(value, true, what)
    }

    /// Evaluate one expression-valued sim field that is a STAT (a
    /// `damage.stats` entry, `hits_per_use` included). Fail-closed on
    /// non-finite only: a stat is not a quantity of anything and may
    /// legitimately be negative.
    ///
    /// PRECONDITION: as [`Sim::eval_quantity`].
    fn eval_stat(
        &self,
        value: &CompiledValue,
        what: impl FnOnce() -> String,
    ) -> Result<f64, PlanError> {
        self.eval_field(value, false, what)
    }

    /// Shared body of [`Sim::eval_quantity`]/[`Sim::eval_stat`] — never
    /// guesses a default and never clamps. `what` labels the field AND the
    /// instant, and is invoked only on the error path, so the happy path
    /// allocates nothing (the cost fields are evaluated inside the
    /// rotation's per-decision rule walk).
    fn eval_field(
        &self,
        value: &CompiledValue,
        nonneg: bool,
        what: impl FnOnce() -> String,
    ) -> Result<f64, PlanError> {
        debug_assert_eq!(
            self.scratch.slots[self.sim_plan.sim_base], self.time,
            "sim expression evaluated against a STALE slot tail — call \
             `refresh_time_varying_slots` first (see `Sim::eval_quantity`)"
        );
        let x = value.eval(&self.scratch.slots);
        if !x.is_finite() || (nonneg && x < 0.0) {
            return Err(PlanError {
                what: format!(
                    "{}: evaluated to {x} (must be finite{})",
                    what(),
                    if nonneg { " and >= 0" } else { "" }
                ),
            });
        }
        Ok(x)
    }

    /// Label for one `cost`/`gain` entry's fail-closed error — names the
    /// field AND the instant, since `cost` is evaluated at two DIFFERENT
    /// instants (merely considering a rule, versus actually casting) and a
    /// reader needs to tell them apart. Built only on the error path.
    ///
    /// In practice a BAD cost surfaces `"at a rotation decision"`: the
    /// executor never commits to a cast without checking affordability
    /// first, at the same instant and against the same slots, so
    /// [`Sim::begin_cast`]'s own `"at cast start"` evaluation cannot be
    /// reached with a value [`Sim::afford`] has not already rejected. The
    /// cast-start label exists because that evaluation genuinely happens
    /// there — it is the one that gets SPENT.
    fn resource_field_label(
        &self,
        action: usize,
        ri: usize,
        kind: &str,
        instant: &str,
        now: f64,
    ) -> String {
        format!(
            "action `{}` {kind} `{}` {instant} (t={now})",
            self.sim_plan.actions[action].name, self.sim_plan.resources[ri].name
        )
    }

    /// ONE pass over `action`'s cost map at the current instant, answering
    /// both of the rule walk's questions at once (see [`Afford`]): every
    /// amount is evaluated exactly once per decision, and a cost
    /// EXPRESSION is therefore never evaluated two or three times to
    /// answer "payable?" and then "when?".
    ///
    /// An expression cost is taken at its value AS OF now — this solves
    /// "when does linear regen reach the cost the rotation is looking at
    /// right now", it does NOT predict where a time-varying cost is
    /// heading. If the value has moved by the time the scheduled `Wake`
    /// fires, that decision re-evaluates and, if still short, schedules
    /// the next wake from there (see the module docs).
    ///
    /// PRECONDITION: as [`Sim::eval_quantity`].
    fn afford(&self, action: usize, now: f64, instant: &str) -> Result<Afford, PlanError> {
        let mut latest = now;
        let mut never = false;
        for (ri, amt) in &self.sim_plan.actions[action].cost {
            let ri = *ri;
            // Every entry is evaluated even once `never` is known, so a
            // fail-closed value in a LATER entry is never masked by an
            // unaffordable earlier one.
            let amt = self.eval_quantity(amt, || {
                self.resource_field_label(action, ri, "cost", instant, now)
            })?;
            if never {
                continue;
            }
            let cur = self.resource_amount_now(ri, now);
            if cur >= amt {
                continue;
            }
            let regen = self.resource_regen[ri];
            if regen <= 0.0 || amt > self.resource_max[ri] {
                never = true;
                continue;
            }
            let t = now + (amt - cur) / regen;
            if t > latest {
                latest = t;
            }
        }
        Ok(if never {
            Afford::Never
        } else if latest > now {
            Afford::At(latest)
        } else {
            Afford::Now
        })
    }

    /// `action`'s cost map evaluated at the current instant, ready to
    /// spend. Materialized into a `Vec` so the amounts are fixed BEFORE
    /// any resource is mutated (a cost expression that reads a resource
    /// must not see a sibling cost entry's deduction).
    ///
    /// PRECONDITION: as [`Sim::eval_quantity`].
    fn eval_costs(
        &self,
        action: usize,
        now: f64,
        instant: &str,
    ) -> Result<Vec<(usize, f64)>, PlanError> {
        self.sim_plan.actions[action]
            .cost
            .iter()
            .map(|(ri, amt)| {
                let amt = self.eval_quantity(amt, || {
                    self.resource_field_label(action, *ri, "cost", instant, now)
                })?;
                Ok((*ri, amt))
            })
            .collect()
    }

    /// `action`'s gain map evaluated at the current instant (cast
    /// complete), materialized before any resource is credited for the
    /// same reason as [`Sim::eval_costs`].
    ///
    /// PRECONDITION: as [`Sim::eval_quantity`].
    fn eval_gains(&self, action: usize, now: f64) -> Result<Vec<(usize, f64)>, PlanError> {
        self.sim_plan.actions[action]
            .gain
            .iter()
            .map(|(ri, amt)| {
                let amt = self.eval_quantity(amt, || {
                    self.resource_field_label(action, *ri, "gain", "at cast complete", now)
                })?;
                Ok((*ri, amt))
            })
            .collect()
    }

    fn mark_starved(&mut self, ri: usize, now: f64) {
        if self.resources[ri].starved_since.is_none() {
            self.resources[ri].starved_since = Some(now);
        }
    }

    fn clear_starved(&mut self, ri: usize, now: f64) {
        if let Some(since) = self.resources[ri].starved_since.take() {
            self.resources[ri].time_starved += now - since;
        }
    }

    /// Spend `costs` — already evaluated by the caller at the cast-start
    /// instant (see [`Sim::eval_costs`]).
    fn pay_cost(&mut self, costs: &[(usize, f64)], now: f64) {
        for &(ri, amt) in costs {
            self.settle_resource(ri, now);
            self.resources[ri].amount -= amt;
            self.clear_starved(ri, now);
            self.trace_resource(ri, ResourceChange::Cost, self.traced_cast_id());
        }
    }

    /// Credit `action`'s gains AT CAST COMPLETE — the amounts are
    /// evaluated here, at that instant (see the module docs' table).
    fn apply_gain(&mut self, action: usize, now: f64) -> Result<(), PlanError> {
        if self.sim_plan.actions[action].gain.is_empty() {
            return Ok(());
        }
        self.refresh_time_varying_slots();
        let sim_plan = self.sim_plan;
        let gain = sim_plan.actions[action].gain.iter().map(|(_, v)| v);
        self.fill_for_action_values(action, gain, "at cast complete")?;
        let gains = self.eval_gains(action, now)?;
        for (ri, amt) in gains {
            self.settle_resource(ri, now);
            let max = self.resource_max[ri];
            self.resources[ri].amount = (self.resources[ri].amount + amt).min(max);
            self.trace_resource(ri, ResourceChange::Gain, self.traced_cast_id());
        }
        Ok(())
    }

    /// Refresh the sim slot array's TIME-VARYING tail (everything past the
    /// stat/condition prefix — see module docs). Cheap; called before
    /// every `when`/`chance`/`cast_time` evaluation so those always see
    /// the current instant.
    fn refresh_time_varying_slots(&mut self) {
        let now = self.time;
        let sim_plan = self.sim_plan;
        let sb = sim_plan.sim_base;
        self.scratch.slots[sb] = now;
        self.scratch.slots[sb + 1] = self.duration;

        let resource_base = sb + 2;
        for ri in 0..sim_plan.resources.len() {
            self.scratch.slots[resource_base + ri] = self.resource_amount_now(ri, now);
        }
        let cooldown_base = resource_base + sim_plan.resources.len();
        for ai in 0..sim_plan.actions.len() {
            self.scratch.slots[cooldown_base + ai] =
                (self.actions[ai].cooldown_ready_at - now).max(0.0);
        }
        let buff_base = cooldown_base + sim_plan.actions.len();
        for bi in 0..sim_plan.buffs.len() {
            self.scratch.slots[buff_base + bi] = if self.buffs[bi].instances.is_empty() {
                0.0
            } else {
                1.0
            };
        }
        let buff_remaining_base = buff_base + sim_plan.buffs.len();
        for bi in 0..sim_plan.buffs.len() {
            self.scratch.slots[buff_remaining_base + bi] = self.longest_remaining(bi, now);
        }
        let casts_base = buff_remaining_base + sim_plan.buffs.len();
        for ai in 0..sim_plan.actions.len() {
            self.scratch.slots[casts_base + ai] = self.actions[ai].casts as f64;
        }
        let stacks_base = casts_base + sim_plan.actions.len();
        for bi in 0..sim_plan.buffs.len() {
            self.scratch.slots[stacks_base + bi] = self.buffs[bi].stacks() as f64;
        }
        // The two reserved segment words. The objective region after them
        // (`SimPlan::objective_base`) is deliberately NOT written here: it
        // is filled only by `Sim::fill_objective_slots`, immediately
        // before a program that reads it, and this refresh never touches
        // it — so a refresh between a fill and its read cannot clobber
        // the fill.
        let done = sim_plan.segments_done_slot;
        self.scratch.slots[done] = f64::from(self.segments_done);
        self.scratch.slots[done + 1] = f64::from(self.segments_total - self.segments_done);
        // The in-cast words and ranges (see `SimPlan::gcd_remaining_slot`).
        let g = sim_plan.gcd_remaining_slot;
        let n = sim_plan.actions.len();
        self.scratch.slots[g] = (self.gcd_ready_at - now).max(0.0);
        self.scratch.slots[g + 1] = self.in_flight.map_or(0.0, |(_, t)| (t - now).max(0.0));
        for ai in 0..n {
            self.scratch.slots[g + 2 + ai] =
                f64::from(self.in_flight.is_some_and(|(a, _)| a == ai));
            self.scratch.slots[g + 2 + n + ai] = f64::from(self.prev_gcd == Some(ai));
        }
        // `since_roll.<proc>` and `since_fire.<proc>`.
        let np = sim_plan.procs.len();
        for pi in 0..np {
            self.scratch.slots[sim_plan.since_base + pi] = now - self.procs[pi].last_roll;
            self.scratch.slots[sim_plan.since_base + np + pi] = now - self.procs[pi].last_fire;
        }
        // `spent.<resource>`.
        for (ri, r) in self.resources.iter().enumerate() {
            self.scratch.slots[sim_plan.spent_base + ri] = r.spent;
        }
        // `react.<buff>`, for the tracked buffs only (no other slot of
        // the range is ever read).
        if let Some(re) = &sim_plan.reaction {
            for &bi in &re.buffs {
                self.scratch.slots[re.base + bi] = self.perceived_stacks(bi, now) as f64;
            }
        }
    }

    /// `react.<bi>` at `now`: the live count once no reaction is
    /// pending, else `min(seen, live count)` — a loss is seen at once
    /// (see [`crate::simdef::ReactionDef`]).
    fn perceived_stacks(&self, bi: usize, now: f64) -> usize {
        let live = self.buffs[bi].stacks();
        let each = self
            .sim_plan
            .reaction
            .as_ref()
            .is_some_and(|c| c.gains == ReactGains::Each);
        match &self.reacts[bi] {
            Some(r) if each => {
                let ended = r.pending.iter().filter(|(at, _)| *at <= now).count();
                (r.seen + ended).min(live)
            }
            Some(r) if now < r.at => r.seen.min(live),
            _ => live,
        }
    }

    /// [`ReactGains::Each`]: fold buff `bi`'s pending gains whose delay
    /// has ended at `now` into `seen`, capped at `cap` (the live count:
    /// a loss since is seen at once).
    fn fold_ended_gains(&mut self, bi: usize, now: f64, cap: usize) {
        if let Some(r) = self.reacts[bi].as_mut() {
            let before = r.pending.len();
            r.pending.retain(|(at, _)| *at > now);
            r.seen = (r.seen + before - r.pending.len()).min(cap);
        }
    }

    /// A gain of tracked buff `bi` from `before` stacks: start (or
    /// restart) its reaction and schedule the wake at its end — see
    /// [`crate::simdef::ReactionDef`] for the rule. A no-op for an
    /// untracked buff (no draw, no event). A `seen` gain (a proc's
    /// [`crate::simdef::ProcDef::seen`] held) is perceived at once: any
    /// pending reaction ends (its wake goes stale), and nothing is drawn
    /// or scheduled.
    fn react_gain(&mut self, bi: usize, before: usize, seen: bool) -> Result<(), PlanError> {
        let now = self.time;
        let Some(cfg) = &self.sim_plan.reaction else {
            return Ok(());
        };
        if self.reacts[bi].is_none() {
            return Ok(());
        }
        if cfg.gains == ReactGains::Each {
            return self.react_gain_each(bi, before, seen);
        }
        let cfg = self.sim_plan.reaction.as_ref().expect("checked above");
        let Some(r) = self.reacts[bi].as_mut() else {
            return Ok(());
        };
        if seen {
            r.at = now;
            r.generation += 1;
            return Ok(());
        }
        // Pending: keep the earlier perceived count, lowered by any loss
        // since (`before` is the count this gain starts from). Not
        // pending: the player saw exactly `before`.
        r.seen = if now < r.at {
            r.seen.min(before)
        } else {
            before
        };
        let delay = draw_reaction(cfg, r.rng.as_mut());
        r.at = now + delay;
        r.generation += 1;
        let (at, generation) = (r.at, r.generation);
        // A zero delay is no reaction at all: the decision every event
        // already runs sees the gain.
        if at > now {
            self.schedule(
                at,
                Event::ReactWake {
                    buff: bi,
                    generation,
                },
            )?;
        }
        Ok(())
    }

    /// [`crate::simdef::SimDefaults::channel_lag`]: a channel just
    /// landed its last segment — hold every rule until `now + lag` and
    /// wake the rotation then. A no-op without the block.
    fn start_channel_lag(&mut self) -> Result<(), PlanError> {
        let Some((mean, stddev)) = self.sim_plan.channel_lag else {
            return Ok(());
        };
        let lag = match self.lag_rng.as_mut() {
            None => mean,
            Some(rng) if stddev > 0.0 => {
                // Box–Muller, as for reactions.
                let u1 = 1.0 - rng.next_f64();
                let u2 = rng.next_f64();
                let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
                (mean + stddev * z).max(0.0)
            }
            Some(_) => mean,
        };
        if lag > 0.0 {
            self.lag_until = self.time + lag;
            self.schedule(self.lag_until, Event::Wake)?;
        }
        Ok(())
    }

    /// [`Sim::react_gain`] under [`ReactGains::Each`]: every stack this
    /// gain adds (`before` → the live count) is perceived its own delay
    /// after now; see [`ReactGains`] for the rule.
    fn react_gain_each(&mut self, bi: usize, before: usize, seen: bool) -> Result<(), PlanError> {
        let now = self.time;
        let live = self.buffs[bi].stacks();
        // Gains already perceived first, then whatever a loss took: the
        // seen count falls to `before`, and pending stacks beyond it
        // (the latest-ending first) are gone.
        self.fold_ended_gains(bi, now, before);
        let cfg = self.sim_plan.reaction.as_ref().expect("tracked buff");
        let r = self.reacts[bi].as_mut().expect("tracked buff");
        let keep = before.saturating_sub(r.seen);
        if r.pending.len() > keep {
            r.pending.sort_by(|a, b| a.0.total_cmp(&b.0));
            r.pending.truncate(keep);
        }
        if seen {
            r.seen = live;
            r.pending.clear();
            return Ok(());
        }
        let mut wakes = Vec::new();
        for _ in before..live {
            let delay = draw_reaction(cfg, r.rng.as_mut());
            if delay > 0.0 {
                r.generation += 1;
                r.pending.push((now + delay, r.generation));
                wakes.push((now + delay, r.generation));
            } else {
                // A zero delay is no reaction at all.
                r.seen += 1;
            }
        }
        for (at, generation) in wakes {
            self.schedule(
                at,
                Event::ReactWake {
                    buff: bi,
                    generation,
                },
            )?;
        }
        Ok(())
    }

    /// Write every `objective.<name>` slot for the current instant: ONE
    /// deterministic [`Plan::evaluate_phase`] against `world` and the
    /// effective phase (slice 6, spec §5.6). Called immediately before
    /// evaluating a program whose `reads_objectives` is set — and ONLY
    /// then, so every config that reads no objective takes exactly its
    /// pre-slice-6 path (no extra Plan evaluation, no RNG change).
    ///
    /// - [`ObjectiveWorld::Plain`]: the effective build (base + live
    ///   buffs' contributions) — buff `duration`, proc `chance`, rule
    ///   `when`.
    /// - [`ObjectiveWorld::Part`]: that action's (or segment's)
    ///   `damage.stats` overlay folded onto the effective build, through
    ///   the SAME construction a measured cast uses
    ///   ([`Sim::overlay_build_for_action`] — one `BuildState` clone per
    ///   fill, plus the overlay map's per-stat key clones), evaluated at
    ///   THIS field's instant, not the measure instant (so `gain` sees
    ///   `casts.<self>` one lower than the measured overlay, and a
    ///   cost/cooldown overlay sees pre-payment resources, `cast_time`'s
    ///   post-payment ones);
    ///   a part with no `damage` (a utility action, a segmented action's
    ///   action-level fields, a wind-up segment) falls back to the plain
    ///   build. `instant` names the position for that overlay's
    ///   positioned error.
    ///
    /// COST: one `evaluate_phase` per fill (zero-allocation on the
    /// `Plain` path); a rule `when` or a `cost` reading objectives fills
    /// once per rule per decision. A `Part` fill on a damaging action adds
    /// the overlay clone above.
    ///
    /// Never sampled, never an RNG draw, in either mode: the read is the
    /// branch-weighted EXPECTED objective by definition. A non-finite
    /// objective is written as-is and left for the field's own
    /// fail-closed check to report at its instant.
    ///
    /// No staleness can leak: the region is written as a whole at every
    /// fill, read only by programs that are always filled for first, and
    /// a program that does not read objectives never loads these slots
    /// whatever they hold.
    ///
    /// PRECONDITION: the time-varying tail is current
    /// ([`Sim::refresh_time_varying_slots`]) — the overlay's stat
    /// expressions read it.
    fn fill_objective_slots(
        &mut self,
        world: ObjectiveWorld,
        instant: &'static str,
    ) -> Result<(), PlanError> {
        let overlay = match world {
            ObjectiveWorld::Part(action, part) if self.part_damage(action, part).is_some() => {
                Some(self.overlay_build_for_action(action, part, self.time, instant)?)
            }
            _ => None,
        };
        // `plan`, `effective_*` and `scratch.{eval,slots}` are DISJOINT
        // fields of `self`, so the objective slice can be copied straight
        // into the slot array.
        let build = overlay.as_ref().unwrap_or(&self.effective_damage_build);
        let objs =
            self.plan
                .evaluate_phase(build, &self.effective_phase, &mut self.scratch.eval)?;
        let base = self.sim_plan.objective_base;
        self.scratch.slots[base..base + objs.len()].copy_from_slice(objs);
        Ok(())
    }

    /// [`Sim::fill_objective_slots`] for `action`'s action-level world,
    /// when any of `values` reads an objective; a no-op otherwise.
    fn fill_for_action_values(
        &mut self,
        action: usize,
        values: impl IntoIterator<Item = &'a CompiledValue>,
        instant: &'static str,
    ) -> Result<(), PlanError> {
        if values.into_iter().any(CompiledValue::reads_objectives) {
            self.fill_objective_slots(ObjectiveWorld::Part(action, Part::Whole), instant)?;
        }
        Ok(())
    }

    /// Walk the rotation, chaining instant (`cast_time == 0`) casts, until
    /// the character is mid-cast, nothing is eligible, or a wake has been
    /// scheduled for the earliest moment something WILL become eligible.
    ///
    /// A config where some action's `cast_time` evaluates to `0`, whose
    /// `cooldown` is `0.0`, and whose cost is (and stays) payable has NO
    /// FINITE ANSWER — the rotation would legitimately cast that action
    /// infinitely many times at the same instant, so its true `dps` is
    /// unbounded/undefined, not some number this executor merely failed to
    /// compute. Rather than hang (P6 review/C1), this loop counts
    /// consecutive zero-time completions chained at THIS decision instant
    /// (never across a real time advance — a fresh call to
    /// `attempt_decision` gets a fresh counter) and, past
    /// [`INSTANT_CHAIN_LIMIT`], fails closed with a [`PlanError`] naming the
    /// offending action and instant rather than spinning forever.
    fn attempt_decision(&mut self) -> Result<(), PlanError> {
        let mut instant_chain: u32 = 0;
        loop {
            // Mid-cast, only `while_casting` rules are scanned (and none
            // exist in a config that never names one: the early return).
            let in_cast_scan = self.mid_cast;
            if in_cast_scan && !self.sim_plan.any_while_casting {
                return Ok(());
            }
            let now = self.time;
            self.refresh_time_varying_slots();

            let sim_plan = self.sim_plan;
            let mut chosen: Option<usize> = None;
            let mut wake: Option<(f64, usize)> = None;

            for (ridx, rule) in sim_plan.rules.iter().enumerate() {
                if in_cast_scan && !rule.while_casting {
                    continue;
                }
                let Some((cd_ready, afford)) =
                    self.rule_gates(ridx, now, "at a rotation decision", false)?
                else {
                    continue;
                };
                if gates_pass_now(cd_ready, afford, now) {
                    chosen = Some(ridx);
                    break;
                }
                let resource_time = match afford {
                    Afford::Now => Some(now),
                    Afford::At(t) => Some(t),
                    Afford::Never => None,
                };
                if let Some(rt) = resource_time {
                    let candidate = rt.max(cd_ready);
                    if wake.is_none_or(|(t, _)| candidate < t) {
                        wake = Some((candidate, ridx));
                    }
                    // `defaults.queue_window`: the rule's own blockers
                    // (cooldown, cost), NOT the GCD lock, ready soon —
                    // wait for it rather than cast below it.
                    if let (Some(q), false) = (sim_plan.queue_window, in_cast_scan) {
                        let own = rt.max(self.actions[rule.action].cooldown_ready_at);
                        if own > now && own <= now + q {
                            break; // `wake` already holds the earliest.
                        }
                    }
                }
            }

            if let Some(ridx) = chosen {
                let action = sim_plan.rules[ridx].action;
                if in_cast_scan {
                    self.begin_in_cast(ridx)?;
                } else {
                    self.cast_rule = Some(ridx);
                    self.begin_cast(action)?;
                    if self.mid_cast {
                        return Ok(());
                    }
                }
                instant_chain += 1;
                if instant_chain > INSTANT_CHAIN_LIMIT {
                    return Err(PlanError {
                        what: format!(
                            "instant-cast livelock: action `{}` at t={now} — zero \
                             cast time, zero cooldown, payable cost — {INSTANT_CHAIN_LIMIT} \
                             consecutive zero-time completions without time advancing; \
                             this config has no finite dps (see `Sim::attempt_decision`'s \
                             doc comment)",
                            self.sim_plan.actions[action].name
                        ),
                    });
                }
                continue; // instant cast — chain, retry at the same `now`.
            }

            if let Some((t, ridx)) = wake {
                let action = self.sim_plan.rules[ridx].action;
                let cd_ready = self.actions[action].cooldown_ready_at;
                if cd_ready <= now {
                    // Cooldown isn't the blocker — whatever's short here IS
                    // resource starvation. A later rule's fill may have
                    // overwritten the objective region since this
                    // action's afford check, so fill again.
                    let cost = sim_plan.actions[action].cost.iter().map(|(_, v)| v);
                    self.fill_for_action_values(action, cost, "at a rotation decision")?;
                    let costs = self.eval_costs(action, now, "at a rotation decision")?;
                    for (ri, amt) in costs {
                        if self.resource_amount_now(ri, now) < amt {
                            self.mark_starved(ri, now);
                        }
                    }
                }
                self.schedule(t, Event::Wake)?;
            }
            return Ok(());
        }
    }

    /// Rule `ridx`'s gates at `now`, in decision order: its `when`
    /// (objective slots filled first if it reads them), then its action's
    /// cooldown and cost (the cost's objective world filled first if it
    /// reads one). `None` = `when` is false, so the rule is skipped;
    /// otherwise `Some((cooldown_ready_at, afford))` — the rule is
    /// eligible NOW iff [`gates_pass_now`]. The ONE per-rule eligibility check:
    /// [`Sim::attempt_decision`] uses both halves (choice and wake),
    /// [`Sim::try_cancel`] only the eligible-now answer. `instant` names
    /// the position for any positioned error.
    ///
    /// `cancel_scan` (only [`Sim::try_cancel`] sets it): the `when` half
    /// reads the boundary's live segment words, but the cost half is
    /// checked in the world the cost is PAID in — [`Sim::begin_cast`]'s,
    /// where a cancel has already zeroed both words — so the afford
    /// answer and the amount actually paid agree. The two word slots
    /// are zeroed for the cost half and restored after it, whatever
    /// the answer. (Cooldown readiness reads no slot.) At a rotation
    /// decision the words are already 0, so the flag would change
    /// nothing there.
    ///
    /// PRECONDITION: the time-varying tail is current
    /// ([`Sim::refresh_time_varying_slots`]).
    fn rule_gates(
        &mut self,
        ridx: usize,
        now: f64,
        instant: &'static str,
        cancel_scan: bool,
    ) -> Result<Option<(f64, Afford)>, PlanError> {
        self.rule_gates_with(ridx, now, instant, cancel_scan, GcdLock::Holds)
    }

    /// [`Sim::rule_gates`] with the GCD lock's part chosen: under
    /// [`GcdLock::Ignored`] a GCD-bound action's readiness is its
    /// cooldown alone ([`crate::simdef::Rule::interrupt_immediate`]).
    fn rule_gates_with(
        &mut self,
        ridx: usize,
        now: f64,
        instant: &'static str,
        cancel_scan: bool,
        gcd: GcdLock,
    ) -> Result<Option<(f64, Afford)>, PlanError> {
        let sim_plan = self.sim_plan;
        let rule = &sim_plan.rules[ridx];
        if let Some(w) = &rule.when {
            if w.reads_objectives {
                self.fill_objective_slots(ObjectiveWorld::Plain, instant)?;
            }
            if w.eval(&self.scratch.slots) == 0.0 {
                return Ok(None);
            }
        }
        let action = rule.action;
        // A GCD-bound action is held by the lock exactly like a cooldown,
        // so the eligibility answer and the wake time both see it.
        let cd_ready = match (&sim_plan.actions[action].gcd, gcd) {
            (Some(_), GcdLock::Holds) => self.actions[action]
                .cooldown_ready_at
                .max(self.gcd_ready_at),
            _ => self.actions[action].cooldown_ready_at,
        }
        // A channel's lag holds every rule, on or off the GCD.
        .max(self.lag_until);
        let words = sim_plan.segments_done_slot;
        let live_words = cancel_scan.then(|| {
            let live = [self.scratch.slots[words], self.scratch.slots[words + 1]];
            self.scratch.slots[words] = 0.0;
            self.scratch.slots[words + 1] = 0.0;
            live
        });
        let cost = sim_plan.actions[action].cost.iter().map(|(_, v)| v);
        let afford = self
            .fill_for_action_values(action, cost, instant)
            .and_then(|()| self.afford(action, now, instant));
        if let Some([done, remain]) = live_words {
            self.scratch.slots[words] = done;
            self.scratch.slots[words + 1] = remain;
        }
        Ok(Some((cd_ready, afford?)))
    }

    /// The player-cancel check (slice 5, spec §5.3), run by
    /// [`Sim::land_segment`] at each NON-LAST segment boundary of
    /// `action`'s in-flight cast — after that landing's whole transaction
    /// ([`Sim::land`]), before the next segment starts. Returns `true` if
    /// the cast was cancelled and a replacement began (the caller must
    /// then stop: the new cast owns the timeline).
    ///
    /// - Only if the cast's starting rule ([`Sim::cast_rule`]) has
    ///   `interrupt`, and its `interrupt_if` (if any) is nonzero —
    ///   evaluated HERE, against the plain effective build and phase
    ///   (objective slots filled first if it reads them), so it sees
    ///   `segments_done` / `segments_remain` as of this boundary.
    /// - Never at the fight horizon (`now >= duration`): no cast may
    ///   begin there ([`Sim::run_loop`]'s rule), so a cancel that could
    ///   not start its replacement is not made and not counted.
    /// - Only rules ranked ABOVE the starting rule (`0..cast_rule`) are
    ///   scanned, through [`Sim::rule_gates`] — the decision's own
    ///   `when` → cooldown → cost check. The FIRST eligible one wins;
    ///   the same rule and lower ones never cancel. While they are
    ///   evaluated the cast is still in flight, so a `when` there reads
    ///   this boundary's `segments_done` / `segments_remain` too — but
    ///   the cost half is checked with both words 0, the world
    ///   [`Sim::begin_cast`] pays it in (`rule_gates`' `cancel_scan`),
    ///   so the winner never affords one amount and pays another.
    /// - A cancel ends the cast (`mid_cast` false, both segment words
    ///   0), counts `cancelled += 1` on `action`, and begins the winner
    ///   at the same instant with its rule recorded. Nothing else is
    ///   undone or applied: the paid cost and the armed cooldown stand,
    ///   landed segments keep their damage, effects and proc rolls, and
    ///   the unlanded rest — including action-level `gain` and `effects`,
    ///   which run only at the last landing — never happens.
    ///
    /// No stale event can exist: the next segment's `SegmentLand` is
    /// scheduled only after this check, so a cancel needs no cast-id
    /// staleness guard. (Outside interruptions, which land mid-segment,
    /// will need one — slice 7.)
    ///
    /// The check draws no RNG, so EV and Monte Carlo apply the same
    /// rule; their counts agree when the scanned rules' inputs are
    /// deterministic. Allocation-free beyond what the scanned rules'
    /// gates and the winner's cast start already do.
    fn try_cancel(&mut self, action: usize) -> Result<bool, PlanError> {
        let Some(wi) = self.cancel_winner(action)? else {
            return Ok(false);
        };
        self.end_cancelled(action, wi);
        self.cast_rule = Some(wi);
        self.begin_cast(self.sim_plan.rules[wi].action)?;
        Ok(true)
    }

    /// The decision half of [`Sim::try_cancel`]: the index of the first
    /// rule ranked above the in-flight cast's whose gates pass now, when
    /// that rule may cut it (`interrupt` set, `interrupt_if` holding,
    /// before the horizon); `None` otherwise. Changes no state beyond
    /// the slot refreshes its reads need.
    fn cancel_winner(&mut self, action: usize) -> Result<Option<usize>, PlanError> {
        let Some(ridx) = self.cast_rule else {
            return Ok(None);
        };
        let sim_plan = self.sim_plan;
        let rule = &sim_plan.rules[ridx];
        debug_assert_eq!(rule.action, action, "the in-flight cast is its rule's");
        if !rule.interrupt {
            return Ok(None);
        }
        let now = self.time;
        if now >= self.duration {
            return Ok(None);
        }
        self.refresh_time_varying_slots();
        if let Some(gate) = &rule.interrupt_if {
            if gate.reads_objectives {
                self.fill_objective_slots(ObjectiveWorld::Plain, "at a segment boundary")?;
            }
            if gate.eval(&self.scratch.slots) == 0.0 {
                return Ok(None);
            }
        }
        // `interrupt_immediate`: the GCD lock does not hold the winner
        // back (the decision after the cut waits for it instead).
        let gcd = if rule.interrupt_immediate {
            GcdLock::Ignored
        } else {
            GcdLock::Holds
        };
        for wi in 0..ridx {
            let Some((cd_ready, afford)) =
                self.rule_gates_with(wi, now, "at a segment boundary", true, gcd)?
            else {
                continue;
            };
            if gates_pass_now(cd_ready, afford, now) {
                return Ok(Some(wi));
            }
        }
        Ok(None)
    }

    /// End `action`'s in-flight cast as cancelled in favour of rule
    /// `wi`: trace it, clear the in-flight state and count the cancel.
    /// Starts nothing; the caller decides what follows.
    fn end_cancelled(&mut self, action: usize, wi: usize) {
        let sim_plan = self.sim_plan;
        if let Some(cast_id) = self.traced_cast_id() {
            self.emit(SimEventKind::CastCancelled {
                cast_id,
                segments_landed: self.segments_done,
                replacement: &sim_plan.actions[sim_plan.rules[wi].action].name,
            });
        }
        self.mid_cast = false;
        self.in_flight = None;
        self.segments_done = 0;
        self.segments_total = 0;
        self.actions[action].cancelled += 1;
    }

    /// Start `action`'s cast at `self.time`. Both expression-valued
    /// cast-start fields — `cost` and `cooldown` — are evaluated HERE, in
    /// the pre-payment state (an expression reading a resource sees what
    /// the character has BEFORE this cast spends it), and only then is the
    /// cost deducted and the cooldown armed. `cast_time` keeps its P6
    /// instant: evaluated after payment, so a `cast_time` expression still
    /// sees the post-cost resource level.
    /// Begin rule `ridx`'s action INSIDE the in-flight cast (see
    /// [`crate::simdef::Rule::while_casting`]): the whole cast pipeline,
    /// instant (compile guarantees an instant, off-GCD, unsegmented
    /// action), with the outer cast's state set aside and restored after
    /// — its pending `cast_start` snapshot, its rule, its segment words
    /// and its trace id. `mid_cast` and the in-flight record stay as
    /// they are: the outer cast is still in flight, and
    /// `casting.<action>` / `cast_remaining` keep describing it.
    fn begin_in_cast(&mut self, ridx: usize) -> Result<(), PlanError> {
        let action = self.sim_plan.rules[ridx].action;
        let snapshot = self.pending_snapshot.take();
        let rule = self.cast_rule.replace(ridx);
        let words = (self.segments_total, self.segments_done);
        self.segments_total = 0;
        self.segments_done = 0;
        let cast_id = self.traced_cast_id();
        self.in_cast = true;
        let result = self.begin_cast(action);
        self.in_cast = false;
        debug_assert!(
            self.pending_snapshot.is_none(),
            "an instant in-cast action leaves no pending snapshot"
        );
        self.pending_snapshot = snapshot;
        self.cast_rule = rule;
        (self.segments_total, self.segments_done) = words;
        if let Some(trace) = &mut self.trace {
            trace.cast_id = cast_id;
        }
        result
    }

    fn begin_cast(&mut self, action: usize) -> Result<(), PlanError> {
        let now = self.time;
        self.refresh_time_varying_slots();
        // `cost` and `cooldown` share the pre-payment world: one fill.
        let sim_plan = self.sim_plan;
        let a = &sim_plan.actions[action];
        let start_values = a
            .cost
            .iter()
            .map(|(_, v)| v)
            .chain([&a.cooldown])
            .chain(a.gcd.iter());
        self.fill_for_action_values(action, start_values, "at cast start")?;
        let costs = self.eval_costs(action, now, "at cast start")?;
        let cooldown = self.eval_quantity(&self.sim_plan.actions[action].cooldown, || {
            format!(
                "action `{}` cooldown at cast start (t={now})",
                self.sim_plan.actions[action].name
            )
        })?;
        let gcd = match &self.sim_plan.actions[action].gcd {
            Some(v) => Some(self.eval_quantity(v, || {
                format!(
                    "action `{}` gcd at cast start (t={now})",
                    self.sim_plan.actions[action].name
                )
            })?),
            None => None,
        };
        self.trace_cast_start(
            action,
            Some(now + cooldown),
            gcd.map(|seconds| now + seconds),
            None,
        );
        // `spent.<resource>`: every resource, 0 where this cast pays none.
        for r in &mut self.resources {
            r.spent = 0.0;
        }
        for &(ri, amt) in &costs {
            self.resources[ri].spent = amt;
        }
        self.pay_cost(&costs, now);
        self.actions[action].cooldown_ready_at = now + cooldown;
        if let Some(gcd) = gcd {
            self.gcd_ready_at = now + gcd;
            self.prev_gcd = Some(action);
        }
        // `Trigger::OnStart`: the cast is committed; nothing else of it
        // has happened yet, so the refresh below (and everything after
        // it: `cast_time`, the snapshot, an instant landing) sees a fire.
        self.roll_start_procs(action)?;

        self.refresh_time_varying_slots();
        // A segmented action (no `cast_time`): the cast is in flight from
        // here until its LAST landing clears `mid_cast`, instant segments
        // included — so an all-instant cast ends with `mid_cast` false
        // and counts against the instant-chain limit like an instant
        // cast. Segment 0 starts now.
        let Some(cast_time) = sim_plan.actions[action].cast_time.as_ref() else {
            self.mid_cast = true;
            self.segments_total = self.sim_plan.actions[action].segments.len() as u32;
            self.segments_done = 0;
            if !self.start_segment(action, 0)? {
                self.land_segment(action, 0)?;
            }
            return Ok(());
        };
        if cast_time.reads_objectives {
            // After payment and the second refresh: the post-cost world.
            self.fill_objective_slots(ObjectiveWorld::Part(action, Part::Whole), "at cast start")?;
        }
        let ct = cast_time.eval(&self.scratch.slots);
        if !ct.is_finite() || ct < 0.0 {
            return Err(PlanError {
                what: format!(
                    "action `{}`: cast_time evaluated to {ct} (must be finite and >= 0)",
                    self.sim_plan.actions[action].name
                ),
            });
        }
        if ct == 0.0 {
            // An instant cast is ALWAYS measured at the completion
            // position, whatever the resolved `measure` says: the two
            // share the wall-clock instant, and the capture keeps the
            // completion transaction's documented intra-instant position
            // (post-`gain`, post-`casts` increment) — see [`Measure`]
            // for the `casts.<self>` discontinuity this implies.
            self.complete_cast(action)
        } else {
            if self.sim_plan.actions[action].measure == Measure::CastStart {
                debug_assert!(
                    self.pending_snapshot.is_none(),
                    "one cast in flight means at most one pending snapshot"
                );
                // The cast-start world: cost paid, cooldown armed — the
                // world this cast leaves behind as it starts (`casts.<self>`
                // not yet counted, `gain` not yet credited).
                self.pending_snapshot =
                    self.capture_world(action, Part::Whole, true, "at cast start")?;
            }
            self.mid_cast = true;
            self.in_flight = Some((action, now + ct));
            self.schedule(now + ct, Event::CastComplete { action })
        }
    }

    /// An unsegmented cast's completion: the landing transaction with
    /// `first == last` (see [`Sim::land`]).
    fn complete_cast(&mut self, action: usize) -> Result<(), PlanError> {
        self.land(action, Part::Whole)
    }

    /// Start segment `segment` of `action`'s in-flight cast at
    /// `self.time` — its START instant (cast start for segment 0, the
    /// previous landing otherwise). Evaluates its `duration` HERE, under
    /// the live world (finite and `>= 0`, fail-closed and positioned).
    /// A positive duration captures the segment's `cast_start` snapshot
    /// if it measures there and schedules its [`Event::SegmentLand`];
    /// returns `true`. A zero duration schedules nothing and returns
    /// `false`: the caller lands it synchronously, at the landing
    /// position whatever `measure` says (the instant-cast rule).
    fn start_segment(&mut self, action: usize, segment: usize) -> Result<bool, PlanError> {
        let now = self.time;
        self.refresh_time_varying_slots();
        let sim_plan = self.sim_plan;
        let seg = &sim_plan.actions[action].segments[segment];
        if seg.duration.reads_objectives() {
            self.fill_objective_slots(
                ObjectiveWorld::Part(action, Part::Segment(segment)),
                "at segment start",
            )?;
        }
        let d = self.eval_quantity(&seg.duration, || {
            format!(
                "action `{}` segment {segment} duration at segment start (t={now})",
                self.sim_plan.actions[action].name
            )
        })?;
        if let Some(cast_id) = self.traced_cast_id() {
            self.emit(SimEventKind::SegmentStarted {
                cast_id,
                segment,
                duration: d,
            });
        }
        if d == 0.0 {
            return Ok(false);
        }
        if seg.measure == Measure::CastStart {
            debug_assert!(
                self.pending_snapshot.is_none(),
                "one segment in flight means at most one pending snapshot"
            );
            self.pending_snapshot =
                self.capture_world(action, Part::Segment(segment), true, "at segment start")?;
        }
        self.in_flight = Some((action, now + d));
        self.schedule(now + d, Event::SegmentLand { action, segment })?;
        Ok(true)
    }

    /// Land segment `segment` of `action`'s in-flight cast at
    /// `self.time`, then start the next one — landing every following
    /// INSTANT segment synchronously, in this loop (never by recursion),
    /// until a timed segment is scheduled or the last one has landed.
    /// After every NON-LAST landing — synchronous instant ones included —
    /// and before the next segment starts, the player-cancel check
    /// ([`Sim::try_cancel`]) runs; a cancel returns at once, since the
    /// replacement cast owns the timeline from there.
    ///
    /// Under [`SimDefaults::interrupt_before_landing`] the check moves
    /// ahead of each non-last landing ([`Sim::cancel_winner`]); a cut it
    /// decides lets the segment land, then ends the cast with no
    /// replacement begun, so the run loop's decision after this event
    /// picks the next cast afresh.
    ///
    /// [`SimDefaults::interrupt_before_landing`]: crate::simdef::SimDefaults::interrupt_before_landing
    fn land_segment(&mut self, action: usize, segment: usize) -> Result<(), PlanError> {
        let n = self.sim_plan.actions[action].segments.len();
        let before = self.sim_plan.interrupt_before_landing;
        let mut segment = segment;
        loop {
            let next = segment + 1;
            let cut = if before && next < n {
                self.cancel_winner(action)?
            } else {
                None
            };
            self.land(action, Part::Segment(segment))?;
            if next == n {
                return Ok(());
            }
            if let Some(wi) = cut {
                self.end_cancelled(action, wi);
                self.cast_rule = None;
                return Ok(());
            }
            if (!before && self.try_cancel(action)?) || self.start_segment(action, next)? {
                return Ok(());
            }
            segment = next;
        }
    }

    /// The landing transaction for one `part` of `action`'s cast —
    /// `Part::Whole` is an unsegmented completion (`first == last`), and
    /// the order below then IS the pre-segments `complete_cast` order:
    ///
    /// ```text
    /// [last]  apply action `gain`
    /// [first] casts.<action> += 1
    /// [segmented] segments_done += 1
    ///   → measure this part's world, evaluate its damage, credit it
    /// [last]  → end the cast (mid_cast = false)
    ///   → this part's effects, in list order
    /// [last, segmented] → the action-level effects, in list order
    ///   → proc rolls: [first] on_cast, then this part's on_hit,
    ///     on_crit, on_non_crit (damaging parts only)
    /// [last, segmented] → segments_done / segments_total reset to 0
    /// ```
    ///
    /// This is the same order as the canonical diagram in the `sim`
    /// module docs. Both effects lists read the ONE world this landing
    /// measured. Cost: the overlay `BuildState` clone in
    /// [`Sim::capture_world`] happens once per damaging or effect-bearing
    /// LANDING (a wind-up last segment builds one when the action has
    /// effects), so once per segment for a segmented cast instead of once
    /// per cast — the only allocation segments add to the run loop. The
    /// player-cancel check and then the next segment's start (duration,
    /// `cast_start` capture, schedule) follow in [`Sim::land_segment`],
    /// AFTER this transaction's proc rolls and reset.
    fn land(&mut self, action: usize, part: Part) -> Result<(), PlanError> {
        let now = self.time;
        let (first, last) = match part {
            Part::Whole => (true, true),
            Part::Segment(i) => (
                i == 0,
                i + 1 == self.sim_plan.actions[action].segments.len(),
            ),
        };
        // A `cast_start` snapshot captured at this part's start, if any —
        // taken FIRST, so nothing later in this transaction (a proc's
        // free cast, notably) could ever see a stale one.
        let pending = self.pending_snapshot.take();
        // The consumer half of the producer asserts: a pending snapshot
        // can only belong to THIS part (one in flight), and this part
        // only produced one if its resolved measure says so.
        debug_assert!(
            pending.is_none() || self.part_measure(action, part) == Measure::CastStart,
            "a pending snapshot must belong to a cast_start-measured part"
        );
        if last {
            self.apply_gain(action, now)?;
        }
        if first {
            self.actions[action].casts += 1;
        }
        if part != Part::Whole {
            // BEFORE the measure: the landing being measured counts.
            self.segments_done += 1;
        }

        // What the part's sampled crit looked like, for the crit-gated
        // proc rolls (MC only; EV never reads it).
        let mut crit = CritOutcome::Shared(false);
        let complete = match part {
            Part::Whole => "at cast complete",
            Part::Segment(_) => "at segment landing",
        };
        let snap = match pending {
            Some(s) => Some(s),
            // The default instant (`cast_complete`): measure here, in the
            // transaction — after `gain` and the `casts` increment,
            // before this part's effects and proc rolls.
            None => self.capture_world(action, part, true, complete)?,
        };
        let mut damage = None;
        // The landing's sampled fired masks, for its bank deposits: how
        // many hits drew each mask (per_hit), or the one mask × `hits`.
        let mut mask_hits = [0.0f64; 1 << crate::plan::MAX_EVENTS];
        // A travelling landing's impact id: its `impact_scale` deposits
        // wait for it (MC only, like the impact itself).
        let travels = self.sim_plan.actions[action].travel > 0.0;
        let mut impact_id = None;
        if let Some(s) = &snap {
            if let Some(d) = &s.damage {
                let dmg = if self.rng.is_some() {
                    // The whole-count rule runs FIRST whenever per_hit
                    // resolves (see `per_hit_sample_count`), so a
                    // fractional count fails closed even when the
                    // shortcut then skips the sampling.
                    let n = self.per_hit_sample_count(action, d)?;
                    match n {
                        // Per-hit sampling matters only with events to
                        // sample and 2+ hits (n = 0 with events: zero
                        // damage, `Counted { 0, 0 }`). No events or
                        // exactly one hit IS the per_cast path, by
                        // construction: `obj * h` and `obj` summed n
                        // times differ by an ulp for inexact `obj`, and
                        // `h` may sit within HITS_WHOLE_EPSILON of 1.
                        Some(n) => {
                            // Each hit is its OWN sampled draw (hits = 1)
                            // and the damage credited is the SUM. Only
                            // counts are kept — never per-hit masks. The
                            // draws share one world, so the plan reuses a
                            // mask's value once evaluated (bit for bit and
                            // draw for draw the n separate evaluations:
                            // `Plan::evaluate_phase_sampled_repeat`).
                            let mut sum = 0.0;
                            let mut crit_hits = 0u64;
                            let plan = self.plan;
                            let objective = self.sim_plan.damage_objective;
                            let rng = self.rng.as_mut().expect("checked rng.is_some()");
                            plan.evaluate_phase_sampled_repeat(
                                &s.build,
                                &s.phase,
                                rng,
                                n,
                                objective,
                                &mut self.scratch.eval,
                                |hit, mask| {
                                    sum += hit * 1.0;
                                    crit_hits += u64::from(plan.is_crit_bit_set(mask));
                                    mask_hits[mask as usize] += 1.0;
                                },
                            )?;
                            crit = CritOutcome::Counted { crit_hits, hits: n };
                            sum
                        }
                        _ => {
                            let (dmg, c, mask) =
                                self.eval_action_damage_sampled(&s.build, &s.phase, d.hits)?;
                            crit = CritOutcome::Shared(c);
                            mask_hits[mask as usize] += d.hits;
                            dmg
                        }
                    }
                } else {
                    self.eval_action_damage(&s.build, &s.phase, d.hits)?
                };
                self.total_damage += dmg;
                self.phase_damage[self.current_phase] += dmg;
                self.actions[action].damage += dmg;
                self.gather_credit(Source::Action(action), dmg);
                damage = Some(dmg);
                if self.rng.is_some() {
                    if travels {
                        self.last_impact += 1;
                        impact_id = Some(self.last_impact);
                    }
                    self.bank_deposits(
                        action,
                        &s.build,
                        &s.phase,
                        Some(&mask_hits),
                        d.hits,
                        impact_id,
                    )?;
                }
            }
        }

        if last && !self.in_cast {
            self.mid_cast = false;
            self.in_flight = None;
            if part != Part::Whole {
                self.start_channel_lag()?;
            }
        }
        let damage_measure = snap.as_ref().and_then(|s| s.damage.as_ref());
        if let Some(cast_id) = self.traced_cast_id() {
            let crit = damage_measure.map(|d| match d.crit_chance {
                Some(probability) => SimCrit::Expected { probability },
                None => match crit {
                    CritOutcome::Shared(critical) => SimCrit::Shared { critical },
                    CritOutcome::Counted { crit_hits, hits } => SimCrit::Counted {
                        critical_hits: crit_hits,
                        sampled_hits: hits,
                    },
                },
            });
            self.emit(SimEventKind::CastLanded {
                cast_id,
                segment: match part {
                    Part::Whole => None,
                    Part::Segment(segment) => Some(segment),
                },
                completes_cast: last,
                damage,
                hits: damage_measure.map(|d| d.hits),
                crit,
            });
        }
        // The part's OWN effects, before anything this landing merely
        // triggers — see `Sim::apply_action_buffs` for the ordering and
        // for the one measured world its captures read. A segmented
        // action's action-level effects follow at its last landing.
        self.apply_action_buffs(action, part, snap.as_ref())?;
        if last && part != Part::Whole {
            self.apply_action_buffs(action, Part::Whole, snap.as_ref())?;
        }
        // ONE spelling of "was this cast damaging": the measurement's own
        // damage half (a damaging action always has a snapshot, so `snap`
        // being `None` — a utility action without effects — answers no).
        // `hits` rides along to the roll paths for `ProcRolls::PerHit`
        // procs (P8e) — the MEASURED count, from the same snapshot the
        // damage was multiplied by. `None` for the `OnCast` roll (a cast
        // is one event, not a hit count — see [`ProcRolls`]'s scope
        // section) and, vacuously, for a utility cast (no damage half →
        // no hit-trigger roll at all, the long-standing rule).
        if self.rng.is_some() {
            let always = CritOutcome::Shared(true);
            if first {
                self.roll_procs_mc(Trigger::OnCast, always, action, None)?;
            }
            if let Some(d) = damage_measure {
                let travel = self.sim_plan.actions[action].travel;
                if travel > 0.0 {
                    // The hit procs wait for the impact (ActionDef::travel).
                    let impact = Event::Impact {
                        action,
                        crit,
                        hits: d.hits,
                        measured_at: d.measured_at,
                        cast_id: self.traced_cast_id(),
                        deposits: impact_id.expect("a damaging MC landing with travel took an id"),
                    };
                    self.schedule(self.time + travel, impact)?;
                } else {
                    self.roll_hit_procs_mc(crit, action, d)?;
                }
            }
        } else {
            let shared = CritWeight::Shared(1.0);
            // The crit model the expected-uptime q conditions on — the
            // same `crit_chance` / `independent_n` the weights below use.
            // A utility cast rolls `on_cast` only: no crit at all.
            let mut crit_model = CritModel::None;
            if first {
                self.roll_procs_ev(Trigger::OnCast, shared, action, None)?;
            }
            if let Some(d) = damage_measure {
                let crit_chance = d.crit_chance.expect(
                    "capture_world(.., true) fills crit_chance for a \
                     damaging action in EV mode",
                );
                // Same condition as the MC sampling above — and the same
                // whole-count rule, run whenever per_hit resolves so a
                // fractional count fails closed in BOTH modes.
                let independent_n = self.per_hit_sample_count(action, d)?;
                let (on_crit, on_non_crit) = match independent_n {
                    Some(hits) => (
                        CritWeight::Independent {
                            p_hit: crit_chance,
                            hits,
                        },
                        CritWeight::Independent {
                            p_hit: 1.0 - crit_chance,
                            hits,
                        },
                    ),
                    None => (
                        CritWeight::Shared(crit_chance),
                        CritWeight::Shared(1.0 - crit_chance),
                    ),
                };
                let p = crit_chance.clamp(0.0, 1.0);
                crit_model = match independent_n {
                    // `hits` is capped at PER_HIT_ROLL_LIMIT (whole_hits).
                    Some(hits) => CritModel::Independent { p, n: hits as u32 },
                    // `n` is filled per buff from its per_hit rolls.
                    None => CritModel::Shared { p, n: 1 },
                };
                self.roll_procs_ev(Trigger::OnHit, shared, action, Some(d))?;
                self.roll_procs_ev(Trigger::OnCrit, on_crit, action, Some(d))?;
                self.roll_procs_ev(Trigger::OnNonCrit, on_non_crit, action, Some(d))?;
            }
            // One log entry per expected buff for this landing (#33 item 4).
            self.log_expected_rolls(crit_model)?;
        }
        if last {
            // The segmented cast is over: only NOW, after the last
            // landing's whole transaction (effects and proc rolls read
            // `segments_done = n`, `segments_remain = 0`), do both
            // reserved words return to 0 — so they read 0 at the next
            // rotation decision. `segments_remain` is a u32 subtraction
            // (`total - done`), so `done` resets FIRST: no intermediate
            // state ever has `total < done` (resetting `total` first
            // would underflow it). No slot refresh runs between the two
            // statements regardless.
            self.segments_done = 0;
            self.segments_total = 0;
            if let Some(trace) = &mut self.trace {
                trace.cast_id = None;
            }
        }
        Ok(())
    }

    /// `part`'s compiled `damage.stats` map — the action's own for
    /// [`Part::Whole`], the segment's for [`Part::Segment`]. `None` is a
    /// utility action / wind-up segment. Returned at the `SimPlan`'s
    /// lifetime, so iterating it never borrows `self`.
    fn part_damage(
        &self,
        action: usize,
        part: Part,
    ) -> Option<&'a BTreeMap<String, CompiledValue>> {
        let a = &self.sim_plan.actions[action];
        match part {
            Part::Whole => a.damage.as_ref(),
            Part::Segment(i) => a.segments[i].damage.as_ref(),
        }
    }

    /// `part`'s compiled effects list, in execution order.
    fn part_effects(&self, action: usize, part: Part) -> &'a [CompiledEffect] {
        let a = &self.sim_plan.actions[action];
        match part {
            Part::Whole => &a.effects,
            Part::Segment(i) => &a.segments[i].effects,
        }
    }

    /// `part`'s RESOLVED measurement instant (compile already folded
    /// `segment ?? action ?? defaults`).
    fn part_measure(&self, action: usize, part: Part) -> Measure {
        let a = &self.sim_plan.actions[action];
        match part {
            Part::Whole => a.measure,
            Part::Segment(i) => a.segments[i].measure,
        }
    }

    /// The positioned-error prefix naming `part` — "action `x`" or
    /// "action `x` segment i". Error path only.
    fn part_label(&self, action: usize, part: Part) -> String {
        let name = &self.sim_plan.actions[action].name;
        match part {
            Part::Whole => format!("action `{name}`"),
            Part::Segment(i) => format!("action `{name}` segment {i}"),
        }
    }

    /// Capture `action`'s [`WorldSnapshot`] at the CURRENT instant — the
    /// measured world every `Plan` evaluation of this cast will read.
    /// `None` when the cast will run no `Plan` evaluation at all (a
    /// utility action with an empty effects list), so the 0.2.0 default
    /// path pays nothing it did not already pay.
    ///
    /// WHEN this runs is the part's resolved [`Measure`]: [`Sim::land`]
    /// calls it in the landing transaction (`cast_complete`, the
    /// default), and [`Sim::begin_cast`] / [`Sim::start_segment`] call it
    /// at the cast's (or segment's) start for a SCHEDULED `cast_start`
    /// part. An instant cast
    /// is always measured at the completion position, whatever `measure`
    /// says (see [`Measure`] for the discontinuity this implies).
    ///
    /// Everything is taken TOGETHER, here: `damage.stats` (and
    /// `hits_per_use`) are evaluated once into one overlay, the effective
    /// PHASE is cloned beside it, and — when `needs_crit_chance` and the
    /// run is `Mode::Expected` — EV's `on_crit` weight is read off that
    /// same overlay and phase. Deferring any of these to its point of use
    /// would read a LATER world (this cast's own effects and procs can
    /// move buffs and resources in between), so one cast's `Plan` queries
    /// could disagree about the world the cast landed in — and a proc
    /// triggered BY this hit cannot retroactively change whether this hit
    /// crit. Pinned by
    /// `ev_on_crit_weight_is_measured_before_this_casts_own_procs`.
    ///
    /// `needs_crit_chance` is `false` for a proc-triggered free cast,
    /// which rolls no procs and would otherwise pay for a `Plan` query
    /// nothing reads.
    ///
    /// `instant` is the human-readable name of the position this capture
    /// runs at — `"at cast start"` from [`Sim::begin_cast`], `"at cast
    /// complete"` from the completion positions — threaded into every
    /// positioned error a measured value can raise, so an error under
    /// `measure: "cast_start"` names the instant the value was actually
    /// evaluated at (P8f review fix: the label used to hardcode "at cast
    /// complete", which at t=0 under `cast_start` was self-contradictory).
    /// The CALLER supplies it, rather than this method deriving it from
    /// the resolved [`Measure`], because the mapping is not one-to-one:
    /// an instant cast resolves `cast_start` to the completion position.
    ///
    /// # Intra-instant ordering under the default measure
    ///
    /// Under `cast_complete` the completion instant has internal order
    /// (stated in full in [`super`]'s "cast-complete order" section), and
    /// a `damage.stats` expression sees the state AT THIS POINT in it —
    /// AFTER [`Sim::apply_gain`] and this cast's own `casts` increment,
    /// and BEFORE both this cast's own
    /// [`crate::simdef::ActionDef::effects`] and any of its proc rolls.
    /// Concretely: a resource named in a `damage.stats` expression reads
    /// its POST-gain amount, `casts.<this action>` INCLUDES the cast being
    /// measured (so it counts from 1 on the first cast, never 0), and
    /// NEITHER a buff this cast applies itself NOR one applied by a proc
    /// it triggers is visible — a hit cannot be changed by what it causes.
    /// Under `cast_start` both sim-state readings shift to the cast-start
    /// world instead (post-cost, pre-gain, in-flight cast uncounted). All
    /// of it is documented on [`crate::simdef::ActionDamage`] and
    /// [`Measure`].
    fn capture_world(
        &mut self,
        action: usize,
        part: Part,
        needs_crit_chance: bool,
        instant: &'static str,
    ) -> Result<Option<WorldSnapshot>, PlanError> {
        let now = self.time;
        let damaging = self.part_damage(action, part).is_some();
        // A segmented action's LAST landing also runs the action-level
        // effects list, against this same world.
        let runs_action_effects = match part {
            Part::Whole => false,
            Part::Segment(i) => {
                i + 1 == self.sim_plan.actions[action].segments.len()
                    && !self.sim_plan.actions[action].effects.is_empty()
            }
        };
        if !damaging && self.part_effects(action, part).is_empty() && !runs_action_effects {
            return Ok(None);
        }
        self.refresh_time_varying_slots();
        let phase = self.effective_phase.clone();
        let (build, damage) = if damaging {
            let build = self.overlay_build_for_action(action, part, now, instant)?;
            let hits = self.eval_hits_per_use(action, part, now, instant)?;
            let crit_chance = if needs_crit_chance && self.rng.is_none() {
                Some(self.eval_action_crit_chance(&build, &phase)?)
            } else {
                None
            };
            (
                build,
                Some(DamageMeasure {
                    hits,
                    crit_chance,
                    measured_at: now,
                    part,
                }),
            )
        } else {
            // A utility action with effects: its captures read the plain
            // effective build — the frozen-build rule P7d set, captured
            // HERE so both action paths share one code path (and, P8c,
            // one phase).
            (self.effective_damage_build.clone(), None)
        };
        Ok(Some(WorldSnapshot {
            build,
            phase,
            damage,
        }))
    }

    /// The per-cast overlay build: the effective damage build (base +
    /// active buffs' contributions) with `action`'s own `damage.stats`
    /// overlaid on top (`hits_per_use` excluded — read directly by
    /// [`Sim::eval_hits_per_use`], never fed to the `Plan`; see
    /// [`crate::simdef::ActionDamage`]). Built ONCE per cast, at the
    /// action's measured instant ([`Sim::capture_world`] — cast complete
    /// by default, cast start under [`Measure::CastStart`]), and shared
    /// by every per-cast `Plan` query that cast needs (EV damage, EV crit
    /// chance, sampled damage+mask) so all of them see the identical
    /// stats.
    ///
    /// Each value is evaluated at THIS instant (the caller refreshes the
    /// slot array's time-varying tail first) and need only be FINITE — a
    /// stat may legitimately be negative. `instant` is the caller's name
    /// for the position, for the positioned error.
    fn overlay_build_for_action(
        &self,
        action: usize,
        part: Part,
        now: f64,
        instant: &'static str,
    ) -> Result<BuildState, PlanError> {
        let damage_stats = self
            .part_damage(action, part)
            .expect("caller checked damage.is_some()");
        let mut build = self.effective_damage_build.clone();
        for (k, v) in damage_stats {
            if k == "hits_per_use" {
                continue;
            }
            let v = self.eval_stat(v, || {
                format!(
                    "{} damage.stats `{k}` {instant} (t={now})",
                    self.part_label(action, part)
                )
            })?;
            build.stats.insert(k.clone(), v);
        }
        Ok(build)
    }

    /// `action`'s per-cast hit count — `damage.stats`'s `hits_per_use`
    /// entry (default `1.0` when absent), evaluated at the same measured
    /// instant and under the same finite-only rule as the rest of that
    /// map.
    fn eval_hits_per_use(
        &self,
        action: usize,
        part: Part,
        now: f64,
        instant: &'static str,
    ) -> Result<f64, PlanError> {
        match self
            .part_damage(action, part)
            .expect("caller checked damage.is_some()")
            .get("hits_per_use")
        {
            Some(v) => self.eval_stat(v, || {
                format!(
                    "{} damage.stats `hits_per_use` {instant} (t={now})",
                    self.part_label(action, part)
                )
            }),
            None => Ok(1.0),
        }
    }

    /// `damage_objective × hits` for one completed cast, EV mode:
    /// `Plan::evaluate_phase`'s branch-blended value over the cast's
    /// measured world — both halves from its [`WorldSnapshot`], so a
    /// `cast_start`-measured cast is priced in the phase it was measured
    /// in, not the one it happens to complete in.
    fn eval_action_damage(
        &mut self,
        build: &BuildState,
        phase: &Phase,
        hits: f64,
    ) -> Result<f64, PlanError> {
        let objs = self
            .plan
            .evaluate_phase(build, phase, &mut self.scratch.eval)?;
        Ok(objs[self.sim_plan.damage_objective] * hits)
    }

    /// EV mode only: the probability the `"crit"` event fires for one hit
    /// of this cast — see [`Plan::crit_chance`]'s docs for the naming
    /// convention and the fail-soft `0.0` when this game has no `"crit"`
    /// event. Used to weight `on_crit` proc accumulation (see
    /// [`Sim::roll_procs_ev`]'s doc comment). Like its two damage-query
    /// siblings, it takes the measured world's phase explicitly — the
    /// caller ([`Sim::capture_world`]) has the snapshot's clone in hand,
    /// so the one-world invariant is mechanized rather than resting on a
    /// single-caller prose claim.
    fn eval_action_crit_chance(
        &mut self,
        build: &BuildState,
        phase: &Phase,
    ) -> Result<f64, PlanError> {
        self.plan.crit_chance(build, phase, &mut self.scratch.eval)
    }

    /// MC mode only: `damage_objective × hits` for one completed cast,
    /// SAMPLED (`Plan::evaluate_phase_sampled`) — returns the damage AND
    /// whether the sampled branch fired the `"crit"` event
    /// (`Plan::is_crit_bit_set`), which `complete_cast` feeds straight
    /// into the `on_crit` proc roll (no separate crit-probability query
    /// needed in MC mode — the coin was already flipped).
    fn eval_action_damage_sampled(
        &mut self,
        build: &BuildState,
        phase: &Phase,
        hits: f64,
    ) -> Result<(f64, bool, u32), PlanError> {
        let plan = self.plan;
        let rng = self.rng.as_mut().expect("caller checked rng.is_some()");
        let (objs, mask) =
            plan.evaluate_phase_sampled(build, phase, rng, &mut self.scratch.eval)?;
        let dmg = objs[self.sim_plan.damage_objective] * hits;
        let is_crit = plan.is_crit_bit_set(mask);
        Ok((dmg, is_crit, mask))
    }

    /// Every bank buff's deposit for one damaging landing of `action`,
    /// measured in `(build, phase)`. `mask_hits[m]` is how many hits drew
    /// fired mask `m` (a sampled landing); `None` is a free cast, whose
    /// damage is the expected value and whose deposit is too (`hits ×`
    /// the expected objective). See [`crate::simdef::BankDef`].
    ///
    /// `impact` is a travelling landing's impact id: a bank with an
    /// `impact_scale` then holds its deposit (with the scale's landing
    /// value) for [`Sim::impact_deposit`] instead of making it now.
    fn bank_deposits(
        &mut self,
        action: usize,
        build: &BuildState,
        phase: &Phase,
        mask_hits: Option<&[f64; 1 << crate::plan::MAX_EVENTS]>,
        hits: f64,
        impact: Option<u64>,
    ) -> Result<(), PlanError> {
        for bi in 0..self.sim_plan.buffs.len() {
            let Some(bank) = self.sim_plan.buffs[bi].bank else {
                continue;
            };
            let amount = match mask_hits {
                Some(counts) => {
                    let mut sum = 0.0;
                    for (mask, &n) in counts.iter().enumerate() {
                        if n != 0.0 {
                            let objs = self.plan.evaluate_phase_forced(
                                build,
                                phase,
                                mask as u32,
                                &mut self.scratch.eval,
                            )?;
                            sum += objs[bank.objective] * n;
                        }
                    }
                    sum
                }
                None => {
                    let objs = self
                        .plan
                        .evaluate_phase(build, phase, &mut self.scratch.eval)?;
                    objs[bank.objective] * hits
                }
            };
            match (impact, bank.impact_scale) {
                (Some(id), Some(si)) => {
                    let scale = self.eval_impact_scale(si)?;
                    if !(scale.is_finite() && scale > 0.0) {
                        return Err(self.impact_scale_error(bi, action, scale, "landing", "> 0"));
                    }
                    self.impact_deposits.push(ImpactDeposit {
                        id,
                        buff: bi,
                        amount,
                        scale,
                    });
                }
                _ => self.bank_deposit(bi, amount, action)?,
            }
        }
        Ok(())
    }

    /// Bank `impact_scale` program `si`, against the live world now.
    fn eval_impact_scale(&mut self, si: usize) -> Result<f64, PlanError> {
        self.refresh_time_varying_slots();
        let prog = &self.sim_plan.impact_scales[si];
        if prog.reads_objectives {
            self.fill_objective_slots(ObjectiveWorld::Plain, "at a bank impact_scale")?;
        }
        Ok(prog.eval(&self.scratch.slots))
    }

    /// A bank `impact_scale` value that failed its check: names the
    /// buff, the action, the instant (`at`: landing / impact) and what
    /// was wanted besides finiteness (`want`, may be empty).
    fn impact_scale_error(
        &self,
        bi: usize,
        action: usize,
        value: f64,
        at: &str,
        want: &str,
    ) -> PlanError {
        PlanError {
            what: format!(
                "buff `{}`: bank impact_scale evaluated to {value} at the {at} of action `{}` \
                 (t={}); it must be finite{}",
                self.sim_plan.buffs[bi].name,
                self.sim_plan.actions[action].name,
                self.time,
                if want.is_empty() {
                    String::new()
                } else {
                    format!(" and {want}")
                }
            ),
        }
    }

    /// At impact `id` of `action`: make every bank deposit its landing
    /// held, `amount × impact_scale(now) / impact_scale(landing)`, in
    /// buff order — see [`crate::simdef::BankDef::impact_scale`].
    fn impact_deposit(&mut self, id: u64, action: usize) -> Result<(), PlanError> {
        while let Some(pos) = self.impact_deposits.iter().position(|d| d.id == id) {
            let d = self.impact_deposits.remove(pos);
            let si = self.sim_plan.buffs[d.buff]
                .bank
                .and_then(|b| b.impact_scale)
                .expect("only an impact_scale bank holds a deposit");
            let scale = self.eval_impact_scale(si)?;
            if !scale.is_finite() {
                return Err(self.impact_scale_error(d.buff, action, scale, "impact", ""));
            }
            self.bank_deposit(d.buff, d.amount * scale / d.scale, action)?;
        }
        Ok(())
    }

    /// EV mode: the accumulator method (see module docs). `weight` multiplies each
    /// qualifying roll's `chance` BEFORE accumulation — `1.0` for `OnCast`/`OnHit`
    /// (every cast/hit qualifies outright), `crit_chance` for `OnCrit` and
    /// `1 − crit_chance` for `OnNonCrit` (its exact complement) — under the
    /// default `per_cast` [`crate::simdef::ActionDef::crit_rolls`] (one
    /// shared mask); a resolved `per_hit` replaces these with the
    /// `CritWeight::Independent` weights below. The `OnCrit` weight is
    /// the EV-consistent choice this task pins, since the design spec is silent on it:
    /// a hit isn't "certainly" a crit in EV mode, so an `on_crit` proc's per-hit
    /// contribution is `proc_chance × P(crit)`, not `proc_chance` outright — this is
    /// exactly what makes the EV accumulator's LONG-RUN fire rate agree with MC mode's
    /// (which only rolls `on_crit` procs on hits that actually sampled a crit).
    ///
    /// ICD semantics (P6 review/I1 — supersedes the original P6d choice of
    /// "accumulate through ICD, defer one fire": that let the accumulator
    /// keep banking qualifying-hit mass while gated, which MC's hard gate
    /// discards outright, and measurably over-fired in any ICD-bound
    /// regime — see module docs). An ICD is now a HARD GATE, exactly
    /// mirroring [`Sim::roll_procs_mc`]: while `now < icd_ready_at`, this
    /// roll contributes NOTHING to `acc` and is skipped outright — no
    /// accumulation, no crossing, no deferred fire (a crossing simply
    /// CANNOT occur mid-ICD anymore, so there is nothing to defer). Once
    /// the ICD clears, accumulation resumes from wherever `acc` was left
    /// by the last fire (`acc -= 1.0`, never reset to `0.0`, so a fire
    /// that overshot `1.0` keeps its leftover fraction) and a crossing
    /// fires immediately — there's never a case where `now >= icd_ready_at`
    /// and `acc` has crossed `1.0` without firing on the spot, so "queue
    /// and resolve at the next qualifying roll" from the old design is
    /// gone along with the deferred flag.
    ///
    /// `action` is the cast that produced this event, matched against each
    /// proc's [`crate::simdef::ProcDef::actions`] filter (see
    /// [`Sim::proc_considers`]). A filtered-out cast is not this proc's
    /// event at all: it banks NOTHING, exactly like an ICD-gated roll.
    ///
    /// # `per_hit` rolling (P8e)
    ///
    /// `measure` is the cast's [`DamageMeasure`] — its MEASURED
    /// `hits_per_use` (the same value its damage was multiplied by) plus
    /// the instant it was measured at. `None` for the `OnCast` roll and
    /// never present for a utility cast. A proc whose resolved
    /// [`ProcRolls`] is `per_hit` accumulates ONCE PER HIT instead of
    /// once per cast — [`Sim::proc_roll_count`] turns the measured count
    /// into the literal loop count (fail-closed on a fractional value).
    /// Inside the loop:
    ///
    /// - `chance × weight` is evaluated ONCE, before the loop: the hits
    ///   are simultaneous and land in one measured world, so a fire
    ///   mid-loop (its buff, its free cast) is never visible to its own
    ///   sibling hits' chance — it IS visible to later procs in the
    ///   batch (the per-proc refresh below) and to later casts. Pinned
    ///   by `chance_is_evaluated_once_per_cast_not_once_per_hit`.
    /// - The ICD hard gate applies BETWEEN hits exactly as it applies
    ///   between casts: a fire arms `icd_ready_at = now + icd`, and
    ///   since every remaining hit shares this `now`, any `icd > 0`
    ///   gates them all — one fire per cast, the ICD-at-one-instant
    ///   rule ([`ProcRolls`]'s docs; banking the gated hits' mass
    ///   instead would re-create exactly the EV-over-MC inflation I1
    ///   removed — see
    ///   `ev_procs_match_mc_in_the_per_hit_icd_bound_regime_regression`).
    ///   `icd: 0` never gates, so multiple crossings per cast can fire.
    ///
    /// # Crit weight ([`CritWeight`], slice 3 of #33)
    ///
    /// `weight` scales the proc's `chance`. `Shared(w)` is the one
    /// per-cast weight (`1.0` for `on_cast`/`on_hit`; `p` / `1 − p` for
    /// the crit-gated triggers under a per_cast `crit_rolls`).
    /// `Independent { p_hit, hits }` is the resolved-per_hit case (events
    /// in the plan, `hits != 1`), where hits crit independently:
    ///
    /// - a `per_cast` proc: one roll at `chance × (1 − (1 − p_hit)^hits)`
    ///   — "any hit qualifies";
    /// - a `per_hit` proc with `icd > 0`: ONE accumulation of
    ///   `1 − (1 − q)^hits`, `q = clamp(chance, 0, 1) × p_hit` (MC's
    ///   effective per-hit probability, so `chance > 1` agrees) — the ICD
    ///   allows at most one fire per cast, so multiplying by `hits`
    ///   would double-count;
    /// - a `per_hit` proc with `icd: 0`: `hits` accumulations of
    ///   `chance × p_hit`, unchanged from the shared-mask arithmetic.
    ///
    /// The hard ICD gate and the `actions` filter run before any of it.
    fn roll_procs_ev(
        &mut self,
        trigger: Trigger,
        weight: CritWeight,
        action: usize,
        measure: Option<&DamageMeasure>,
    ) -> Result<(), PlanError> {
        let now = self.time;
        for pi in 0..self.sim_plan.procs.len() {
            if self.sim_plan.procs[pi].trigger != trigger {
                continue;
            }
            if !self.proc_considers(pi, action) {
                continue;
            }
            // Before the ICD gate, so a per_hit/fractional-hits config
            // contradiction surfaces on the FIRST qualifying cast, not
            // whenever the ICD happens to be open.
            let rolls = self.proc_roll_count(pi, action, measure)?;
            if now < self.procs[pi].icd_ready_at {
                // ICD hard gate (I1): this roll's mass is discarded, not
                // banked — matches `roll_procs_mc`'s "skip outright".
                continue;
            }
            // Per-proc, not once per batch: an EARLIER proc in this same
            // batch may have fired and applied a buff / free-cast, and a
            // `chance` expression must see that (the stat/condition prefix
            // already refolded on such a change — this keeps the
            // time-varying tail, `buff.*`/`buff_remaining.*`/resources/
            // `casts.*`, telling the same story). Once per CAST, not per
            // hit — see the doc comment.
            self.refresh_time_varying_slots();
            if self.sim_plan.procs[pi].chance.reads_objectives {
                self.fill_objective_slots(ObjectiveWorld::Plain, "at a proc roll")?;
            }
            let base = self.sim_plan.procs[pi].chance.eval(&self.scratch.slots);
            self.procs[pi].last_roll = now;
            if !self.sim_plan.procs[pi].expected_buffs.is_empty() {
                // Before the accumulator step: D is captured at the first
                // contributor, before this proc's own fire can move state.
                self.add_expected_roll(pi, trigger, base, rolls)?;
            }
            let (chance, rolls) = match weight {
                CritWeight::Shared(w) => (base * w, rolls),
                CritWeight::Independent { p_hit, hits } => {
                    let p_hit = p_hit.clamp(0.0, 1.0);
                    // `hits` is capped at PER_HIT_ROLL_LIMIT (whole_hits).
                    let n = hits as i32;
                    match (
                        self.sim_plan.procs[pi].rolls,
                        self.sim_plan.procs[pi].icd > 0.0,
                    ) {
                        // Any hit qualifies the cast: one roll.
                        (ProcRolls::PerCast, _) => (base * (1.0 - (1.0 - p_hit).powi(n)), 1),
                        // The ICD arms on the first fire and the hits
                        // are simultaneous: at most ONE fire per cast,
                        // so ONE accumulation of P(>= 1 hit fires).
                        (ProcRolls::PerHit, true) => {
                            let q = base.clamp(0.0, 1.0) * p_hit;
                            (1.0 - (1.0 - q).powi(n), 1)
                        }
                        // No gate: every hit accumulates, as always.
                        (ProcRolls::PerHit, false) => (base * p_hit, rolls),
                    }
                }
            };
            for _ in 0..rolls {
                if now < self.procs[pi].icd_ready_at {
                    // A fire earlier in THIS loop armed the ICD; `now` is
                    // constant across the loop, so every remaining hit is
                    // gated — `break` and per-hit `continue` are provably
                    // the same here, and `break` says so.
                    break;
                }
                self.procs[pi].acc += chance;
                // `PROC_FIRE_EPSILON` tolerance: a mathematically-exact
                // crossing (e.g. 10 additions of 0.3, which sums to exactly
                // 3.0 in decimal) can land a hair BELOW 1.0 in `f64` (`0.3`
                // itself has no exact binary representation, and repeated
                // `+=` compounds the rounding) — without the tolerance this
                // crossing would be silently missed, breaking the hand-worked
                // pin `ev_accumulator_fractional_chance_fires_at_hand_worked_hit_indices`
                // documents (10th hit lands at `0.9999999999999998`, not
                // `1.0`, without this).
                if self.procs[pi].acc >= 1.0 - PROC_FIRE_EPSILON {
                    self.fire_proc(pi, now)?;
                }
            }
        }
        Ok(())
    }

    /// Fold proc `pi`'s roll (`trigger`, its resolved [`ProcRolls`], the
    /// UNWEIGHTED `base` chance, and its roll count `rolls`) into the
    /// per-cast-event [`ExpectedRoll`] of every EV expected buff it
    /// applies. The crit weighting is NOT applied here: [`q_of`]
    /// conditions on the crit model the block builds once per landing.
    /// The first contributor to a buff in this block captures its D and
    /// consumes the entry's seq (at this roll's instant, before the
    /// accumulator step).
    ///
    /// Fail-closed on a non-finite `base`: the accumulator path silently
    /// never crosses on a NaN, but a log entry would carry it into P, so
    /// here it is a positioned error naming the proc, the buff and the
    /// instant.
    fn add_expected_roll(
        &mut self,
        pi: usize,
        trigger: Trigger,
        base: f64,
        rolls: u64,
    ) -> Result<(), PlanError> {
        let sim_plan = self.sim_plan;
        let proc_def = &sim_plan.procs[pi];
        if !base.is_finite() {
            return Err(PlanError {
                what: format!(
                    "proc `{}` chance evaluated to {base} at a proc roll (t={}): it applies \
                     `ev_uptime: expected` buff `{}`, whose roll probability must be finite",
                    proc_def.name, self.time, sim_plan.buffs[proc_def.expected_buffs[0]].name
                ),
            });
        }
        // `rolls` is capped at PER_HIT_ROLL_LIMIT (whole_hits).
        let n = rolls as u32;
        for &bi in &proc_def.expected_buffs {
            if !self.expected_rolls[bi].touched {
                let duration = self.eval_buff_duration(bi)?;
                // The entry's seq is taken HERE, at its roll (design:
                // "each log entry consumes a seq at its roll"), not after
                // the block — so a same-instant event a LATER proc in the
                // block schedules orders after this entry's age-out.
                self.seq += 1;
                self.expected_rolls[bi] = ExpectedRoll {
                    touched: true,
                    duration,
                    seq: self.seq,
                    ..ExpectedRoll::IDLE
                };
            }
            let r = &mut self.expected_rolls[bi];
            r.nf.add(trigger, proc_def.rolls, base, n);
            if proc_def.rolls == ProcRolls::PerHit
                && matches!(trigger, Trigger::OnCrit | Trigger::OnNonCrit)
            {
                // The measured hit count a shared crit outcome gates.
                r.hits = n;
            }
        }
        Ok(())
    }

    /// After one landing's four EV trigger loops: turn each touched
    /// expected buff's [`ExpectedRoll`] into ONE log entry — `q =`
    /// [`q_of`] under `crit` (a `Shared` model takes the buff's recorded
    /// hit count) — and reset the scratch. A `q` of 0 logs nothing
    /// (exact: it would multiply every older weight by 1), so a cast no
    /// proc can fire from leaves no entry and schedules no age-out.
    /// Buff-index order (each entry's seq was already taken at its first
    /// contributor's roll).
    fn log_expected_rolls(&mut self, crit: CritModel) -> Result<(), PlanError> {
        for k in 0..self.expected_list.len() {
            let bi = self.expected_list[k];
            let r = self.expected_rolls[bi];
            if !r.touched {
                continue;
            }
            self.expected_rolls[bi] = ExpectedRoll::IDLE;
            let crit = match crit {
                CritModel::Shared { p, .. } => CritModel::Shared { p, n: r.hits },
                other => other,
            };
            let q = q_of(&r.nf, crit).clamp(0.0, 1.0);
            if q > 0.0 {
                self.log_expected(bi, q, r.duration, r.seq)?;
            }
        }
        Ok(())
    }

    /// How many rolls proc `pi` presents for ONE qualifying event (P8e):
    /// `1` under [`ProcRolls::PerCast`] (the default — hits-blind, the
    /// long-standing behavior) and for any roll that carries no
    /// measurement (`measure: None` — the `OnCast` roll, whose event is
    /// the cast itself); the measured hit count under
    /// [`ProcRolls::PerHit`].
    ///
    /// Fail-closed, twice: `per_hit` rolls a LITERAL count, so a
    /// measured `hits_per_use` that is not a whole number `>= 0` (a
    /// fractional value is an EV averaging device with no per-hit
    /// reading) is a positioned error naming the proc, the action, and
    /// the value — the whole-number test tolerating float noise by
    /// [`HITS_WHOLE_EPSILON`] (an expression like `2 + 0.1 * 10` lands
    /// within a hair of its intended whole number, a genuine 2.5 never
    /// does). And a count above [`PER_HIT_ROLL_LIMIT`] is the same
    /// positioned error naming the limit — one config line must not
    /// hang the run loop (that constant's doc carries the rationale and
    /// the two large-float edges the cap closes for free).
    ///
    /// The match is deliberately EXHAUSTIVE over [`ProcRolls`] (in-crate,
    /// where `#[non_exhaustive]` does not force a wildcard): a third
    /// policy must be classified HERE, not silently fall through to one
    /// roll — the `class_rank` discipline (P8d).
    fn proc_roll_count(
        &self,
        pi: usize,
        action: usize,
        measure: Option<&DamageMeasure>,
    ) -> Result<u64, PlanError> {
        match (self.sim_plan.procs[pi].rolls, measure) {
            (ProcRolls::PerCast, _) | (ProcRolls::PerHit, None) => Ok(1),
            (ProcRolls::PerHit, Some(m)) => self.whole_hits(action, m, || {
                format!("proc `{}` rolls per_hit", self.sim_plan.procs[pi].name)
            }),
        }
    }

    /// The ONE selection of the per-hit crit path, shared by the MC
    /// sampling and the EV weights so both choose by the same condition:
    /// `Some(n)` iff the action's `crit_rolls` resolves `per_hit`, the
    /// plan has events, and the measured count `n != 1` (`n = 0` is
    /// `Some(0)`: no samples, no crit-gated rolls). The whole-count rule
    /// runs whenever per_hit resolves, even when the answer is `None`,
    /// so a fractional count fails closed in both modes.
    fn per_hit_sample_count(
        &self,
        action: usize,
        d: &DamageMeasure,
    ) -> Result<Option<u64>, PlanError> {
        if self.sim_plan.actions[action].crit_rolls != ProcRolls::PerHit {
            return Ok(None);
        }
        let n = self.whole_hits(action, d, || "crit_rolls resolves to per_hit".to_string())?;
        Ok((self.plan.has_events() && n != 1).then_some(n))
    }

    /// The whole-hit-count rule shared by every per-hit consumer of a
    /// measured `hits_per_use` — a `per_hit` proc's roll count
    /// ([`Sim::proc_roll_count`]) and a `per_hit` action's crit sampling
    /// (`complete_cast`, via `ActionDef::crit_rolls`). `why` names the
    /// caller's reason (a closure, formatted only on the error path — no
    /// allocation on the run loop) and opens the error ("proc `x` rolls per_hit" /
    /// "crit_rolls resolves to per_hit"), so the check is never copied.
    ///
    /// The error stamps `m.measured_at` — the instant the value was
    /// MEASURED (`Sim::capture_world`'s `now`), not `self.time` (the
    /// roll instant): under `measure: "cast_start"` the two differ by the
    /// cast time, and "measured X at t" must name the measurement (P8f
    /// review fix). Whole-number test tolerance is [`HITS_WHOLE_EPSILON`];
    /// the cap is [`PER_HIT_ROLL_LIMIT`].
    fn whole_hits(
        &self,
        action: usize,
        m: &DamageMeasure,
        why: impl FnOnce() -> String,
    ) -> Result<u64, PlanError> {
        let h = m.hits;
        let n = h.round();
        if !h.is_finite() || n < 0.0 || (h - n).abs() > HITS_WHOLE_EPSILON {
            return Err(PlanError {
                what: format!(
                    "{}, but {} measured hits_per_use {h} at t={} \
                     — per-hit rolling needs a whole number >= 0",
                    why(),
                    self.part_label(action, m.part),
                    m.measured_at
                ),
            });
        }
        if n > PER_HIT_ROLL_LIMIT {
            return Err(PlanError {
                what: format!(
                    "{}, but {} measured hits_per_use {h} at t={} \
                     — per-hit rolling is capped at {PER_HIT_ROLL_LIMIT} rolls per cast",
                    why(),
                    self.part_label(action, m.part),
                    m.measured_at
                ),
            });
        }
        Ok(n as u64)
    }

    /// MC mode: procs ROLL exactly — `rng.next_f64() < chance`, no
    /// accumulator, ICD a HARD gate (a roll blocked by ICD is simply
    /// SKIPPED, not deferred or remembered — MC mode has no analogue of
    /// the EV accumulator's carry-over, by design: each iteration is an
    /// independent sample of what actually happens, and "an ICD-gated
    /// near-miss quietly banks itself for later" is exactly the kind of
    /// EV-only smoothing MC mode exists to NOT do). `outcome` gates the
    /// roll: `Shared(true)` for `OnCast`/`OnHit` (every cast/hit qualifies),
    /// and — mirroring `roll_procs_ev`'s `on_crit` weighting, but exactly
    /// rather than probabilistically — whether THIS hit's sampled branch
    /// actually fired the `"crit"` event for `OnCrit` (see
    /// [`Sim::eval_action_damage_sampled`]), and its negation (`!is_crit`)
    /// for `OnNonCrit`.
    ///
    /// `action` is the cast that produced this event, matched against each
    /// proc's [`crate::simdef::ProcDef::actions`] filter (see
    /// [`Sim::proc_considers`]) BEFORE the RNG is touched — a filtered-out
    /// cast consumes no draw, so adding a filter genuinely removes rolls
    /// from the stream rather than rolling and discarding.
    ///
    /// # `per_hit` rolling (P8e)
    ///
    /// `measure` as on [`Sim::roll_procs_ev`]. A `per_hit` proc presents
    /// one Bernoulli draw PER MEASURED HIT ([`Sim::proc_roll_count`]),
    /// with the same two loop rules as EV's: `chance` evaluated once
    /// per cast (before the loop — the hits share one world), and the
    /// ICD hard-gating the remaining hits after a mid-loop fire. A
    /// gated hit consumes NO draw, exactly as a gated cast consumes
    /// none — the gate precedes the draw, and that ORDER is observable
    /// through every later consumer of the stream: in the chance-1 /
    /// `icd > 0` degenerate case each open cast's first draw fires and
    /// gates the rest, so the per-hit stream collapses to the per-cast
    /// stream EXACTLY (pinned by full-report byte-equality against
    /// downstream consumers in
    /// `mc_gated_hits_consume_no_draw_the_streams_collapse_at_chance_one`;
    /// a draw-then-discard spelling shifts every later sample). At
    /// fractional chance `per_hit` genuinely consumes more draws — each
    /// un-gated hit draws, fire or not; that is the point of the knob.
    /// Under the default `per_cast` the loop runs once and the draw
    /// stream is byte-identical to 0.3.0's — proven by the untouched
    /// suite and the byte-identical `diablo4_rotation` MC block.
    ///
    /// # Crit outcome (`crit_rolls`)
    ///
    /// Under a resolved `crit_rolls` of `per_cast` the outcome is
    /// `CritOutcome::Shared`: the hits share the cast's ONE sampled crit
    /// mask and the flag gates the whole loop — the hits are
    /// simultaneous, so they cannot disagree about whether the cast
    /// crit, which is what makes EV's per-hit `weight × hits`
    /// accumulation the expectation of this path (pinned by
    /// `ev_and_mc_agree_under_per_hit_on_crit_regression`). Under
    /// `per_hit` it is `CritOutcome::Counted`: each hit was its own
    /// sample, a `per_cast` proc rolls once when ANY hit qualifies for
    /// its trigger, and a `per_hit` proc rolls once per qualifying hit
    /// (a count of 0 is not an event: no ICD check, no draw).
    fn roll_procs_mc(
        &mut self,
        trigger: Trigger,
        outcome: CritOutcome,
        action: usize,
        measure: Option<&DamageMeasure>,
    ) -> Result<(), PlanError> {
        if outcome == CritOutcome::Shared(false) {
            return Ok(());
        }
        let now = self.time;
        for pi in 0..self.sim_plan.procs.len() {
            if self.sim_plan.procs[pi].trigger != trigger {
                continue;
            }
            if !self.proc_considers(pi, action) {
                continue;
            }
            // Before the ICD gate — see `roll_procs_ev`.
            let rolls = match outcome {
                CritOutcome::Shared(_) => self.proc_roll_count(pi, action, measure)?,
                // Per-hit crit sampling: the qualifying hits are THIS
                // trigger's own (crit hits for `OnCrit`, the rest for
                // `OnNonCrit`) and the whole-count rule already passed
                // in `complete_cast`. A per_cast proc qualifies on any
                // such hit and presents one roll; a per_hit proc one
                // roll per such hit. Zero → not an event for this proc
                // (no ICD check, no draw).
                CritOutcome::Counted { crit_hits, hits } => {
                    let k = match trigger {
                        Trigger::OnNonCrit => hits - crit_hits,
                        _ => crit_hits,
                    };
                    match self.sim_plan.procs[pi].rolls {
                        ProcRolls::PerCast => u64::from(k > 0),
                        ProcRolls::PerHit => k,
                    }
                }
            };
            if rolls == 0 {
                continue;
            }
            if self.procs[pi].icd_ready_at > now {
                continue; // hard gate — no accumulation, no memory.
            }
            // Per-proc — see `roll_procs_ev` for why. Once per CAST, not
            // per hit — also see `roll_procs_ev`.
            self.refresh_time_varying_slots();
            if self.sim_plan.procs[pi].chance.reads_objectives {
                self.fill_objective_slots(ObjectiveWorld::Plain, "at a proc roll")?;
            }
            let chance = self.sim_plan.procs[pi].chance.eval(&self.scratch.slots);
            self.procs[pi].last_roll = now;
            for _ in 0..rolls {
                if self.procs[pi].icd_ready_at > now {
                    // A fire earlier in THIS loop armed the ICD; `now` is
                    // constant, so every remaining hit is gated and draws
                    // nothing (see `roll_procs_ev`'s twin comment).
                    break;
                }
                // A fresh short-lived borrow of `self.rng`, released
                // before `run_proc_effects` below needs `&mut self` in
                // full (calling `self.apply_buff`/`self.free_cast`).
                let roll = self
                    .rng
                    .as_mut()
                    .expect("caller checked rng.is_some()")
                    .next_f64();
                if roll < chance {
                    self.procs[pi].fire_count += 1;
                    self.procs[pi].last_fire = now;
                    self.procs[pi].icd_ready_at = now + self.sim_plan.procs[pi].icd;
                    let seen = self.proc_seen(pi)?;
                    self.run_proc_effects(pi, seen)?;
                }
            }
        }
        Ok(())
    }

    /// Whether proc `pi`'s trigger CONSIDERS a cast of `action` — its
    /// [`crate::simdef::ProcDef::actions`] filter, where `None` means
    /// every action (rtce 0.2.0's behavior, and the only one it had).
    ///
    /// Checked FIRST in both roll paths: before the ICD gate, before the
    /// `chance` evaluation, and before any RNG draw. A cast this proc does
    /// not consider is not an event for it at all — it must not bank EV
    /// accumulator mass (which an ICD-gated roll also refuses) and must
    /// not consume a Monte Carlo draw (which an ICD-gated roll also
    /// refuses). `sim::compile` guarantees a `Some` list is non-empty, so
    /// this can never be a proc that silently never fires.
    fn proc_considers(&self, pi: usize, action: usize) -> bool {
        match &self.sim_plan.procs[pi].actions {
            None => true,
            Some(list) => list.contains(&action),
        }
    }

    /// Fire proc `pi` at `now`: consume the accumulator, start the ICD,
    /// run the effects. EV mode only — MC mode's [`Sim::roll_procs_mc`]
    /// has no accumulator to consume, so it starts its own ICD and calls
    /// [`Sim::run_proc_effects`] directly; the effect execution itself is
    /// that ONE shared path in both modes.
    fn fire_proc(&mut self, pi: usize, now: f64) -> Result<(), PlanError> {
        self.procs[pi].acc -= 1.0;
        self.procs[pi].fire_count += 1;
        self.procs[pi].last_fire = now;
        self.procs[pi].icd_ready_at = now + self.sim_plan.procs[pi].icd;
        let seen = self.proc_seen(pi)?;
        self.run_proc_effects(pi, seen)
    }

    /// Proc `pi`'s [`crate::simdef::ProcDef::seen`] at this firing:
    /// `false` when absent, else the expression against the live state
    /// of the firing instant (the time-varying tail refreshed first,
    /// like the `chance` before it; a travelling cast's impact is that
    /// instant), truthy when nonzero — a rule `when`'s convention.
    /// Evaluated BEFORE the firing's effects run, so it never sees them.
    fn proc_seen(&mut self, pi: usize) -> Result<bool, PlanError> {
        let Some(seen) = &self.sim_plan.procs[pi].seen else {
            return Ok(false);
        };
        self.refresh_time_varying_slots();
        if seen.reads_objectives {
            self.fill_objective_slots(ObjectiveWorld::Plain, "at a proc's `seen`")?;
        }
        Ok(seen.eval(&self.scratch.slots) != 0.0)
    }

    /// Execute proc `pi`'s compiled effects, in LIST order — the shared
    /// tail of an EV fire ([`Sim::fire_proc`]) and an MC fire
    /// ([`Sim::roll_procs_mc`]), so the two modes cannot drift.
    ///
    /// Sim state is SEQUENTIAL between entries (the P7b rule, same as the
    /// action-side list): an `apply_buff` is self-bracketing (flush →
    /// mutate → refold → reschedule), and a `cast_action` free cast bumps
    /// `casts.<name>` and lands its gains/damage/own-ApplyBuff before the
    /// next entry runs — so a later entry's `duration` expression reads
    /// all of it (the 0.2/0.1 order pin in `mod effects_list`). A repeated
    /// entry applies that many times (the P7d list precedent).
    ///
    /// `seen`: this firing's [`crate::simdef::ProcDef::seen`] held
    /// ([`Sim::proc_seen`]); it reaches only this list's OWN
    /// `apply_buff` entries — a `cast_action` free cast's effects are an
    /// action's, out of its scope.
    fn run_proc_effects(&mut self, pi: usize, seen: bool) -> Result<(), PlanError> {
        // `sim_plan` is a `&'a` field — reading it out decouples the
        // iteration from `self`'s own borrow (see `Sim`'s docs).
        let sim_plan = self.sim_plan;
        if let Some(cast_id) = self.traced_cast_id() {
            self.emit(SimEventKind::ProcFired {
                proc: &sim_plan.procs[pi].name,
                cast_id,
                icd_ready_at: self.procs[pi].icd_ready_at,
            });
        }
        for effect in &sim_plan.procs[pi].effects {
            match *effect {
                // The PROC path keeps `None` — a proc-applied snapshot
                // captures the ambient effective build, not any cast's
                // overlay (see `Sim::eval_objective`). After an earlier
                // entry in THIS list, "ambient" is the refolded state
                // that entry left behind — sequential, not frozen.
                // An EV expected buff's application is off the
                // accumulator's crossing: the roll block logged it per
                // cast event (see `Sim::land`). The proc's OTHER effects
                // still fire here, discretely.
                CompiledEffect::ApplyBuff(bi) if self.ev_expected[bi] => {}
                CompiledEffect::ApplyBuff(bi) => self.apply_buff(bi, None, seen)?,
                CompiledEffect::CastAction(ai) => self.free_cast(ai, FreeBy::Proc(pi))?,
                CompiledEffect::RemoveBuff(bi) => self.remove_buff(bi)?,
                CompiledEffect::RemoveStack(bi) => self.remove_stack(bi)?,
                CompiledEffect::ExtendBuff(ei) => self.extend_buff(ei)?,
                CompiledEffect::DelayedCast(di) => {
                    let d = sim_plan.delayed_casts[di];
                    self.schedule(
                        self.time + d.after,
                        Event::DelayedCast {
                            action: d.action,
                            proc: pi,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }

    /// A rotation cast's [`Trigger::OnStart`] rolls, at its start (see
    /// [`Sim::begin_cast`]): cast-shaped like `on_cast` — every cast
    /// qualifies (MC `Shared(true)`, EV weight `1`), one roll whatever
    /// the hits (no measure). EV closes the roll block here, with no crit
    /// model, exactly as a utility landing does. With no `on_start` proc
    /// both loops skip every proc: no draw, no accumulation, no log
    /// entry.
    fn roll_start_procs(&mut self, action: usize) -> Result<(), PlanError> {
        if self.rng.is_some() {
            self.roll_procs_mc(Trigger::OnStart, CritOutcome::Shared(true), action, None)
        } else {
            self.roll_procs_ev(Trigger::OnStart, CritWeight::Shared(1.0), action, None)?;
            self.log_expected_rolls(CritModel::None)
        }
    }

    /// Monte Carlo's hit-trigger rolls for one landing (or its impact):
    /// `on_hit`, then `on_crit` against `crit`, then `on_non_crit`
    /// against its complement.
    fn roll_hit_procs_mc(
        &mut self,
        crit: CritOutcome,
        action: usize,
        d: &DamageMeasure,
    ) -> Result<(), PlanError> {
        self.roll_procs_mc(Trigger::OnHit, CritOutcome::Shared(true), action, Some(d))?;
        self.roll_procs_mc(Trigger::OnCrit, crit, action, Some(d))?;
        // The non-crit gate is the complement of the SAME outcome.
        let non_crit = match crit {
            CritOutcome::Shared(b) => CritOutcome::Shared(!b),
            counted @ CritOutcome::Counted { .. } => counted,
        };
        self.roll_procs_mc(Trigger::OnNonCrit, non_crit, action, Some(d))
    }

    /// [`Event::Impact`]: a travelling cast's held bank deposits are
    /// made (`impact_scale`), then its hit procs roll, all traced under
    /// the landing cast's id.
    fn impact(
        &mut self,
        action: usize,
        crit: CritOutcome,
        hits: f64,
        measured_at: f64,
        cast_id: Option<u64>,
        deposits: u64,
    ) -> Result<(), PlanError> {
        let outer = self.traced_cast_id();
        if let Some(trace) = &mut self.trace {
            trace.cast_id = cast_id;
        }
        if !self.impact_deposits.is_empty() {
            self.impact_deposit(deposits, action)?;
        }
        let d = DamageMeasure {
            hits,
            crit_chance: None,
            measured_at,
            part: Part::Whole,
        };
        self.roll_hit_procs_mc(crit, action, &d)?;
        if let Some(trace) = &mut self.trace {
            trace.cast_id = outer;
        }
        Ok(())
    }

    /// A proc-triggered free cast: gains + damage + the action's own
    /// [`crate::simdef::ActionDef::effects`] (P7d), and NOT cost,
    /// cooldown, or any further proc roll (which avoids reentrancy). That
    /// split is the line between an effect OF the action and the cast
    /// PIPELINE around it — the effects list is the former, so omitting it
    /// here would make the same action mean two different things
    /// depending on who cast it, silently. Applying a buff cannot recurse
    /// (only a cast rolls procs), so it costs the reentrancy guard
    /// nothing.
    ///
    /// By default the same in EV and MC mode alike: damage is
    /// `eval_action_damage` (EV/branch-blended), even when the firing
    /// proc itself came from a MC roll, and no proc rolls. An action with
    /// [`crate::simdef::ActionDef::free_cast_procs`] opts in (MC only):
    /// its damage is sampled like a landing's and, after its effects, its
    /// hit procs roll against that outcome. Those procs never cast
    /// (`sim::compile` refuses it), so the reentrancy guard still holds.
    fn free_cast(&mut self, action: usize, by: FreeBy) -> Result<(), PlanError> {
        self.free_cast_scaled(action, by, 1.0)
    }

    /// [`Sim::free_cast`], its damage (and so its bank deposits and the
    /// hits it reports) scaled by `scale`: a periodic buff's partial last
    /// tick ([`crate::simdef::PeriodicDef`]). `1.0` is the plain free cast.
    fn free_cast_scaled(&mut self, action: usize, by: FreeBy, scale: f64) -> Result<(), PlanError> {
        let now = self.time;
        let parent_cast_id = self.traced_cast_id();
        self.trace_cast_start(action, None, None, Some(by));
        self.apply_gain(action, now)?;
        self.actions[action].casts += 1;
        // Same instants as a normal completion — a free cast BEGINS and
        // COMPLETES at the firing proc's instant, so `gain` and
        // `damage.stats` are both evaluated at `now`, against the LIVE
        // ambient world. The P8c boundary, stated outright: a free cast
        // is measured at ITS OWN instant, never frozen to the snapshot of
        // the outer cast whose proc fired it — an earlier effect in the
        // firing proc's list (an `apply_buff`, say) IS visible here, per
        // the P8b sequential rule. Pinned by
        // `a_free_cast_measures_live_ambient_not_the_outer_casts_snapshot`.
        // No crit chance: EV never rolls procs here, and MC samples
        // instead (see this method's doc comment). A free cast begins AND completes here, measured at
        // the completion position — "at cast complete" is its instant
        // whatever either action's `measure` says.
        let snap = self.capture_world(action, Part::Whole, false, "at cast complete")?;
        let mut damage = None;
        // `free_cast_procs` (Monte Carlo only: Expected mode refuses
        // it): the damage is sampled like a landing's, and its outcome
        // feeds the hit procs below.
        let sampled = self.sim_plan.actions[action].free_cast_procs && self.rng.is_some();
        let mut rolled: Option<(bool, f64)> = None;
        if let Some(s) = &snap {
            if let Some(d) = &s.damage {
                let hits = d.hits * scale;
                let dmg = if sampled {
                    if self.per_hit_sample_count(action, d)?.is_some() {
                        return Err(PlanError {
                            what: format!(
                                "action `{}`: `free_cast_procs` draws one crit per free \
                                 cast, but its `crit_rolls` is per_hit over {} hits at t={now}",
                                self.sim_plan.actions[action].name, d.hits
                            ),
                        });
                    }
                    let (dmg, c, mask) =
                        self.eval_action_damage_sampled(&s.build, &s.phase, hits)?;
                    let mut mask_hits = [0.0f64; 1 << crate::plan::MAX_EVENTS];
                    mask_hits[mask as usize] += hits;
                    self.bank_deposits(action, &s.build, &s.phase, Some(&mask_hits), hits, None)?;
                    rolled = Some((c, d.hits));
                    dmg
                } else {
                    let dmg = self.eval_action_damage(&s.build, &s.phase, hits)?;
                    if self.rng.is_some() {
                        self.bank_deposits(action, &s.build, &s.phase, None, hits, None)?;
                    }
                    dmg
                };
                self.total_damage += dmg;
                self.phase_damage[self.current_phase] += dmg;
                self.actions[action].damage += dmg;
                self.gather_credit(Source::Action(action), dmg);
                damage = Some(dmg);
            }
        }
        if let Some(cast_id) = self.traced_cast_id() {
            self.emit(SimEventKind::CastLanded {
                cast_id,
                segment: None,
                completes_cast: true,
                damage,
                hits: snap
                    .as_ref()
                    .and_then(|s| s.damage.as_ref())
                    .map(|d| d.hits * scale),
                crit: rolled.map(|(critical, _)| SimCrit::Shared { critical }),
            });
        }
        // Under THIS free cast's own world — see the doc comment.
        self.apply_action_buffs(action, Part::Whole, snap.as_ref())?;
        if let Some((critical, hits)) = rolled {
            let d = DamageMeasure {
                hits,
                crit_chance: None,
                measured_at: now,
                part: Part::Whole,
            };
            self.roll_hit_procs_mc(CritOutcome::Shared(critical), action, &d)?;
        }
        if let Some(trace) = &mut self.trace {
            trace.cast_id = parent_cast_id;
        }
        Ok(())
    }

    /// The period of swing `si`, evaluated now; finite and `> 0`, else a
    /// run error naming the swing and the instant.
    fn swing_period(&mut self, si: usize) -> Result<f64, PlanError> {
        let now = self.time;
        let sim_plan = self.sim_plan;
        let w = &sim_plan.swings[si];
        self.refresh_time_varying_slots();
        self.fill_for_action_values(w.action, [&w.period], "at a swing")?;
        let p = w.period.eval(&self.scratch.slots);
        if !(p.is_finite() && p > 0.0) {
            return Err(PlanError {
                what: format!(
                    "swing `{}`: period evaluated to {p} at t={now} (must be finite and > 0)",
                    w.name
                ),
            });
        }
        Ok(p)
    }

    /// Swing `si` lands, if still at `generation`: free-cast its action,
    /// then schedule the next swing one period (evaluated after the cast)
    /// from now. Returns whether anything happened (a stale swing decides
    /// nothing).
    fn swing(&mut self, si: usize, generation: u64) -> Result<bool, PlanError> {
        if self.swings[si].generation != generation {
            return Ok(false);
        }
        if let Some(b) = self.sim_plan.swings[si].buff {
            if !self.gate_up(b) {
                // Its buff falls at this very instant: no swing, and the
                // clock stops (the sync after this event agrees).
                let rt = &mut self.swings[si];
                rt.active = false;
                rt.period = None;
                rt.generation += 1;
                return Ok(false);
            }
        }
        self.free_cast(self.sim_plan.swings[si].action, FreeBy::Swing(si))?;
        let period = self.swing_period(si)?;
        let next = self.time + period;
        let rt = &mut self.swings[si];
        rt.next_at = next;
        rt.period = Some(period);
        self.schedule(
            next,
            Event::Swing {
                swing: si,
                generation,
            },
        )?;
        Ok(true)
    }

    /// Whether buff `b` gates a swing on: an instance expiring AFTER now
    /// (one falling at this instant counts as down, whether or not its
    /// expiry event has popped yet).
    fn gate_up(&self, b: usize) -> bool {
        let now = self.time;
        self.buffs[b].instances.iter().any(|i| i.expire_at > now)
    }

    /// Start every idle buff-gated swing whose buff is up (its first
    /// swing `start` from now) and stop every running one whose buff is
    /// down ([`crate::simdef::SwingDef::buff`]).
    fn sync_gated_swings(&mut self) -> Result<(), PlanError> {
        let sim_plan = self.sim_plan;
        for (si, w) in sim_plan.swings.iter().enumerate() {
            let Some(b) = w.buff else {
                continue;
            };
            let up = self.gate_up(b);
            let rt = &mut self.swings[si];
            if up == rt.active {
                continue;
            }
            rt.active = up;
            rt.period = None;
            // A stop leaves the pending swing queued: at its landing the
            // gate is down and it does nothing.
            if up {
                rt.generation += 1;
                let at = self.time + w.start;
                rt.next_at = at;
                let generation = rt.generation;
                self.schedule(
                    at,
                    Event::Swing {
                        swing: si,
                        generation,
                    },
                )?;
            }
        }
        Ok(())
    }

    /// The tick period of periodic buff `bi`, evaluated now; finite and
    /// `> 0`, else a run error naming the buff and the instant.
    fn periodic_period(&mut self, bi: usize) -> Result<f64, PlanError> {
        let now = self.time;
        let sim_plan = self.sim_plan;
        let pd = sim_plan.buffs[bi]
            .periodic
            .as_ref()
            .expect("only a periodic buff has a tick period");
        self.refresh_time_varying_slots();
        self.fill_for_action_values(pd.action, [&pd.period], "at a periodic tick")?;
        let p = pd.period.eval(&self.scratch.slots);
        if !(p.is_finite() && p > 0.0) {
            return Err(PlanError {
                what: format!(
                    "buff `{}` periodic: period evaluated to {p} at t={now} (must be finite and > 0)",
                    sim_plan.buffs[bi].name
                ),
            });
        }
        Ok(p)
    }

    /// Schedule periodic buff `bi`'s next tick one period (evaluated now)
    /// from now, on its current clock generation.
    fn schedule_periodic_tick(&mut self, bi: usize) -> Result<(), PlanError> {
        let period = self.periodic_period(bi)?;
        let now = self.time;
        let b = &mut self.buffs[bi];
        b.periodic_last = now;
        b.periodic_period = period;
        let generation = b.periodic_generation;
        self.schedule(
            now + period,
            Event::PeriodicTick {
                buff: bi,
                generation,
            },
        )
    }

    /// Periodic buff `bi`'s tick, if its clock is still at `generation`
    /// and the buff up: free-cast its action, then (if the window is
    /// still open) schedule the next tick. Returns whether anything
    /// happened (a stale tick decides nothing).
    fn periodic_tick(&mut self, bi: usize, generation: u64) -> Result<bool, PlanError> {
        if self.buffs[bi].instances.is_empty() || self.buffs[bi].periodic_generation != generation {
            return Ok(false);
        }
        let action = self.sim_plan.buffs[bi]
            .periodic
            .as_ref()
            .expect("only a periodic buff schedules a PeriodicTick")
            .action;
        self.free_cast(action, FreeBy::Periodic(bi))?;
        if !self.buffs[bi].instances.is_empty() && self.buffs[bi].periodic_generation == generation
        {
            self.schedule_periodic_tick(bi)?;
        }
        Ok(true)
    }

    /// Periodic buff `bi`'s window is closing by expiry now: pay its
    /// partial last tick, if it has one and a share of a period has
    /// elapsed since the last tick. The buff is still up while it ticks.
    fn periodic_partial_tick(&mut self, bi: usize) -> Result<(), PlanError> {
        let Some(pd) = self.sim_plan.buffs[bi].periodic.as_ref() else {
            return Ok(());
        };
        if !pd.partial {
            return Ok(());
        }
        let b = &self.buffs[bi];
        let share = (self.time - b.periodic_last) / b.periodic_period;
        if share <= 1e-9 {
            return Ok(());
        }
        let share = share.min(1.0);
        self.buffs[bi].periodic_last = self.time;
        self.free_cast_scaled(pd.action, FreeBy::Periodic(bi), share)
    }

    /// Rescale every pending swing whose period has changed since it was
    /// scheduled: the time left × `new / old`
    /// ([`crate::simdef::SwingDef`]'s evaluation instants). A swing not
    /// yet past its `start` is left alone.
    fn rescale_swings(&mut self) -> Result<(), PlanError> {
        self.sync_gated_swings()?;
        for si in 0..self.swings.len() {
            let Some(old) = self.swings[si].period else {
                continue;
            };
            let new = self.swing_period(si)?;
            if new == old {
                continue;
            }
            let now = self.time;
            let rt = &mut self.swings[si];
            let next = now + (rt.next_at - now).max(0.0) * new / old;
            rt.next_at = next;
            rt.period = Some(new);
            rt.generation += 1;
            let generation = rt.generation;
            self.schedule(
                next,
                Event::Swing {
                    swing: si,
                    generation,
                },
            )?;
        }
        Ok(())
    }

    /// The discrete-event loop: pop the earliest event, advance the clock
    /// to it, resolve it, re-decide. Terminates when the heap is empty or
    /// its next event lies strictly PAST the fight horizon.
    ///
    /// # The horizon rule
    ///
    /// The horizon is `t == duration`, and the rule (stated for config
    /// authors in [`super`]'s "fight horizon" section) is:
    ///
    /// - No cast may BEGIN at or after `duration` — `attempt_decision` is
    ///   skipped once the clock reaches the horizon, so the rotation makes
    ///   no new commitments there.
    /// - EVERY event already scheduled AT `duration` is processed. The
    ///   loop DRAINS the instant rather than stopping after the first one.
    /// - Therefore a cast completing exactly at `duration` counts — its
    ///   `casts`, its damage and its `apply_buff` all land.
    ///
    /// The drain is the load-bearing part. Before it, the loop broke on
    /// `time >= duration` immediately after handling ONE event, so any
    /// other event queued at that same instant was silently discarded and
    /// WHICH one survived was decided by the heap's `(time, seq)`
    /// tie-break: a `BuffExpire` landing on the horizon would swallow the
    /// `CastComplete` there, dropping that cast whole. A cast at the
    /// horizon already counted when it was ALONE on the instant, so this
    /// was never "the horizon excludes its boundary" — it was
    /// order-dependent silent damage loss. Pinned by
    /// `cast_completing_at_the_horizon_counts_even_when_a_buff_expires_there`.
    ///
    /// The drain is bounded by [`HORIZON_DRAIN_LIMIT`] and fails closed
    /// naming the looping event — see that constant for why nothing can
    /// reach it today and why it is nonetheless there.
    fn run_loop(&mut self) -> Result<(), PlanError> {
        if self.trace.is_some() {
            self.emit(SimEventKind::SimulationStarted {
                duration: self.duration,
            });
            self.trace_phase();
            for ri in 0..self.resources.len() {
                self.trace_resource(ri, ResourceChange::Initial, None);
            }
        }
        self.attempt_decision()?;
        self.schedule_poll()?;
        let mut horizon_events: u32 = 0;
        // `defaults.settle`: a decision an event asked for, deferred to
        // the last event of its instant.
        let mut deferred = false;
        while let Some(top) = self.heap.peek() {
            if top.time.0 > self.duration {
                break;
            }
            let item = self.heap.pop().expect("just peeked Some");
            self.time = item.time.0;
            // The clock is monotone, so once this is true every remaining
            // event that passes the `> duration` guard above sits at
            // exactly `duration`: this flag IS "we are draining the
            // horizon instant". Monotonicity is a PRECONDITION of
            // `Sim::schedule` (see its doc comment for why every call site
            // upholds it), not a property the heap could supply on its
            // own — the heap orders what it is given, and an event pushed
            // into the past would sort ahead of `self.time` and flip this
            // flag back to false.
            let at_horizon = self.time >= self.duration;
            if at_horizon {
                horizon_events += 1;
                if horizon_events > HORIZON_DRAIN_LIMIT {
                    return Err(self.horizon_drain_error(&item));
                }
            }
            // Every event re-runs the decision, except a stale reaction
            // wake (a restart superseded it: nothing changed here).
            let mut decide = true;
            match item.event {
                Event::CastComplete { action } => self.complete_cast(action)?,
                Event::SegmentLand { action, segment } => self.land_segment(action, segment)?,
                Event::BuffExpire { buff, generation } => {
                    self.handle_buff_expire(buff, generation)?
                }
                Event::ExpectedAgeOut { buff, generation } => {
                    self.handle_expected_age_out(buff, generation)?
                }
                Event::PhaseBoundary { phase } => {
                    self.flush_before_change();
                    self.current_phase = phase;
                    self.trace_phase();
                    self.refresh_after_change()?;
                }
                Event::Wake => {}
                Event::ReactWake { buff, generation } => {
                    let each = self
                        .sim_plan
                        .reaction
                        .as_ref()
                        .is_some_and(|c| c.gains == ReactGains::Each);
                    decide = self.reacts[buff].as_ref().is_some_and(|r| {
                        if each {
                            r.pending.iter().any(|&(_, g)| g == generation)
                        } else {
                            r.generation == generation
                        }
                    });
                    if each && decide {
                        let live = self.buffs[buff].stacks();
                        self.fold_ended_gains(buff, self.time, live);
                    }
                }
                Event::Poll => self.poll_pending = false,
                Event::DelayedCast { action, proc } => {
                    self.free_cast(action, FreeBy::Proc(proc))?
                }
                Event::Swing { swing, generation } => {
                    decide = self.swing(swing, generation)?;
                }
                Event::PeriodicTick { buff, generation } => {
                    decide = self.periodic_tick(buff, generation)?;
                }
                Event::Impact {
                    action,
                    crit,
                    hits,
                    measured_at,
                    cast_id,
                    deposits,
                } => self.impact(action, crit, hits, measured_at, cast_id, deposits)?,
                Event::BankTick { buff, generation } => self.bank_tick(buff, generation)?,
            }
            self.rescale_swings()?;
            let decide = decide || deferred;
            deferred = false;
            if decide && self.sim_plan.settle {
                let now = self.time;
                if self
                    .heap
                    .peek()
                    .is_some_and(|next| next.time.0 == now && next.time.0 <= self.duration)
                {
                    deferred = true;
                    continue;
                }
            }
            // No cast BEGINS at or after the horizon — only already
            // committed ones complete.
            if !at_horizon && decide {
                self.attempt_decision()?;
                self.schedule_poll()?;
                self.rescale_swings()?;
            }
        }
        self.finalize();
        self.emit(SimEventKind::SimulationEnded {
            total_damage: self.total_damage,
        });
        Ok(())
    }

    /// Queue the next [`Event::Poll`] when [`SimDefaults::poll`] is set,
    /// none is pending, and the actor is busy: a cast in flight (only
    /// when some rule is `while_casting`, the only rules a mid-cast
    /// decision scans) or the GCD lock held.
    ///
    /// [`SimDefaults::poll`]: crate::simdef::SimDefaults::poll
    fn schedule_poll(&mut self) -> Result<(), PlanError> {
        let Some(poll) = self.sim_plan.poll else {
            return Ok(());
        };
        let busy = if self.mid_cast {
            self.sim_plan.any_while_casting
        } else {
            self.time < self.gcd_ready_at
        };
        if busy && !self.poll_pending {
            self.poll_pending = true;
            self.schedule(self.time + poll, Event::Poll)?;
        }
        Ok(())
    }

    fn trace_phase(&mut self) {
        self.emit(SimEventKind::PhaseEntered {
            phase: &self.scenario.phases[self.current_phase].name,
            phase_index: self.current_phase,
        });
    }

    /// [`HORIZON_DRAIN_LIMIT`]'s fail-closed error, naming the CONFIG
    /// entity `item` refers to rather than just its variant — the whole
    /// point of the bound is to say WHAT is piling up.
    ///
    /// The wording is deliberately non-committal about CAUSE. The only
    /// reachable case today is a scenario ending in more than
    /// `HORIZON_DRAIN_LIMIT` zero-weight phases, whose boundaries were all
    /// scheduled at construction — nothing rescheduled anything there, so
    /// an error accusing an effect of re-arming itself would misdiagnose
    /// the one case a user can actually hit. Both causes are named, in
    /// likelihood order.
    fn horizon_drain_error(&self, item: &QueueItem) -> PlanError {
        let culprit = match item.event {
            Event::CastComplete { action } => format!(
                "cast completion of action `{}`",
                self.sim_plan.actions[action].name
            ),
            Event::SegmentLand { action, segment } => format!(
                "landing of segment {segment} of action `{}`",
                self.sim_plan.actions[action].name
            ),
            Event::BuffExpire { buff, .. } => {
                format!("expiry of buff `{}`", self.sim_plan.buffs[buff].name)
            }
            Event::ExpectedAgeOut { buff, .. } => format!(
                "roll-log age-out of `ev_uptime: expected` buff `{}`",
                self.sim_plan.buffs[buff].name
            ),
            Event::PhaseBoundary { phase } => {
                format!("phase boundary into `{}`", self.scenario.phases[phase].name)
            }
            Event::Wake => "a rotation wake".to_string(),
            Event::Poll => "a decision poll".to_string(),
            Event::DelayedCast { action, proc } => format!(
                "delayed free cast of `{}` from proc `{}`",
                self.sim_plan.actions[action].name, self.sim_plan.procs[proc].name
            ),
            Event::Impact { action, .. } => {
                format!("impact of `{}`", self.sim_plan.actions[action].name)
            }
            Event::BankTick { buff, .. } => {
                format!("bank tick of buff `{}`", self.sim_plan.buffs[buff].name)
            }
            Event::ReactWake { buff, .. } => {
                format!("reaction to buff `{}`", self.sim_plan.buffs[buff].name)
            }
            Event::Swing { swing, .. } => {
                format!("swing `{}`", self.sim_plan.swings[swing].name)
            }
            Event::PeriodicTick { buff, .. } => {
                format!("periodic tick of buff `{}`", self.sim_plan.buffs[buff].name)
            }
        };
        PlanError {
            what: format!(
                "horizon drain bound exceeded: {culprit} at t={} — more than \
                 {HORIZON_DRAIN_LIMIT} events are scheduled at the fight horizon \
                 (duration={}). Either the scenario piles that many events onto the \
                 last instant (a run of trailing zero-weight phases is the usual way \
                 — each one schedules a boundary at exactly `duration`), or some \
                 effect is rescheduling itself there. See `Sim::run_loop`'s doc \
                 comment.",
                self.time, self.duration
            ),
        }
    }

    fn finalize(&mut self) {
        let now = self.duration;
        self.time = now;
        self.flush_conditions(now);
        self.flush_ticks(now);
        self.flush_expected(now);
        // Index iteration rather than `iter_mut` so the `∫ stacks dt`
        // formula lives in `flush_stacks` alone — the borrow checker was
        // the only reason it was ever written out twice.
        for bi in 0..self.buffs.len() {
            self.flush_stacks(bi);
            let b = &mut self.buffs[bi];
            if !b.instances.is_empty() {
                b.active_seconds += now - b.activated_at;
            }
        }
        for ri in 0..self.resources.len() {
            self.settle_resource(ri, now);
            self.clear_starved(ri, now);
        }
    }

    fn into_report(self) -> SimReport {
        let phases: Vec<PhaseReport> = self
            .scenario
            .phases
            .iter()
            .zip(self.phase_damage.iter())
            .map(|(p, &dmg)| PhaseReport {
                name: p.name.clone(),
                duration: p.weight,
                total_damage: dmg,
                dps: if p.weight > 0.0 { dmg / p.weight } else { 0.0 },
            })
            .collect();

        let total = Totals {
            duration: self.duration,
            total_damage: self.total_damage,
            dps: if self.duration > 0.0 {
                self.total_damage / self.duration
            } else {
                0.0
            },
        };

        let mut actions = BTreeMap::new();
        for (ai, a) in self.sim_plan.actions.iter().enumerate() {
            let rt = &self.actions[ai];
            actions.insert(
                a.name.clone(),
                ActionReport {
                    casts: rt.casts,
                    cancelled: rt.cancelled,
                    damage: rt.damage,
                    share: if total.total_damage > 0.0 {
                        rt.damage / total.total_damage
                    } else {
                        0.0
                    },
                },
            );
        }

        let mut buffs = BTreeMap::new();
        for (bi, b) in self.sim_plan.buffs.iter().enumerate() {
            let rt = &self.buffs[bi];
            let (uptime, avg_stacks) = if self.duration > 0.0 {
                if self.ev_expected[bi] {
                    // At most one stack: both read `∫ P dt / duration`.
                    let u = rt.p_seconds / self.duration;
                    (u, u)
                } else {
                    (
                        rt.active_seconds / self.duration,
                        rt.stack_seconds / self.duration,
                    )
                }
            } else {
                (0.0, 0.0)
            };
            buffs.insert(
                b.name.clone(),
                BuffReport {
                    applications: rt.applications,
                    damage: rt.damage,
                    dps: if self.duration > 0.0 {
                        rt.damage / self.duration
                    } else {
                        0.0
                    },
                    uptime,
                    avg_stacks,
                },
            );
        }

        let mut condition_uptime = BTreeMap::new();
        for (name, acc) in &self.condition_accum {
            condition_uptime.insert(
                name.clone(),
                if self.duration > 0.0 {
                    acc.seconds / self.duration
                } else {
                    0.0
                },
            );
        }

        let mut resources = BTreeMap::new();
        for (ri, r) in self.sim_plan.resources.iter().enumerate() {
            let rt = &self.resources[ri];
            resources.insert(
                r.name.clone(),
                ResourceReport {
                    time_capped: rt.time_capped,
                    time_starved: rt.time_starved,
                },
            );
        }

        let mut proc_counts = BTreeMap::new();
        for (pi, p) in self.sim_plan.procs.iter().enumerate() {
            proc_counts.insert(p.name.clone(), self.procs[pi].fire_count);
        }

        SimReport {
            phases,
            total,
            actions,
            buffs,
            condition_uptime,
            resources,
            proc_counts,
            // A single `Sim::run` (one seed, one timeline) has no
            // distribution to report — `run_monte_carlo` builds its OWN
            // `SimReport` from `iterations` of these raw reports rather
            // than reusing this method (see that function).
            distribution: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::Contribution;
    use crate::gamedef::GameDef;
    use crate::plan::{self, Plan};
    use crate::sim::compile as sim_compile;
    use crate::sim::CompiledValue;
    use crate::simdef::{
        ActionDamage, ActionDef, BuffDef, NumOrExpr, ProcDef, ReapplyPolicy, ResourceDef, Rotation,
        Rule, SimDef, TickObjective,
    };
    use std::collections::BTreeMap;

    // Fixtures shared by the nested test modules below. They live
    // HERE, in the parent, so any group can reach them through its
    // own `use super::*` without a cross-module path.

    /// Verbatim from `plan.rs`'s own `toy_def()`/`toy_build()` (private to
    /// that module's tests) — duplicated here so this module's tests are
    /// self-contained; see `plan.rs`'s `toy_game_hand_worked_single_phase`
    /// for the shared hand-derivation these numbers rest on.
    fn toy_plan() -> Plan {
        let def: GameDef = serde_json::from_str(
            r#"{
              "stats": ["weapon", "power", "crit_chance", "enemy_dr"],
              "conditions": ["enraged"],
              "buckets": { "additive": { "fold": "sum" },
                           "crit_group": { "fold": "summed_group" },
                           "indep": { "fold": "product" } },
              "events": { "crit": { "chance": "crit_chance / 100",
                                     "factor": "1.5 * crit_group" } },
              "pipeline": [
                { "name": "base", "expr": "weapon * (1 + power / 100)" },
                { "name": "hit",
                  "expr": "base * (1 + additive / 100) * event_factors * indep",
                  "branched": true },
                { "name": "dps", "expr": "hit * (1 - enemy_dr / 100)" }
              ],
              "objectives": ["dps"]
            }"#,
        )
        .unwrap();
        plan::compile(&def).unwrap()
    }

    fn toy_build() -> BuildState {
        serde_json::from_str(
            r#"{ "stats": { "weapon": 100.0, "power": 50.0, "crit_chance": 25.0 },
                 "contributions": [
                   { "bucket": "additive", "value": 40.0 },
                   { "bucket": "additive", "value": 30.0, "event": "crit" },
                   { "bucket": "additive", "value": 20.0, "condition": "enraged" },
                   { "bucket": "crit_group", "value": 50.0 },
                   { "bucket": "indep", "value": 10.0 } ] }"#,
        )
        .unwrap()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    // ------------------------------------------------------------------
    // A minimal SimDef shared by the P6d proc/MC fixtures below: a bare
    // one-stat plan (`hit = dmg`, no branching), a spammable 1s-cast
    // `filler` action, and one `apply_buff` proc slot the caller fills in
    // with its own trigger/chance/icd — every fixture below only differs
    // in that proc's config, so the CADENCE (one hit per second, hit N
    // completing at t=N) is identical and hand-worked once, here.
    // ------------------------------------------------------------------
    fn minimal_plan() -> Plan {
        let def: GameDef = serde_json::from_str(
            r#"{ "stats": ["dmg"],
                 "pipeline": [ { "name": "hit", "expr": "dmg" } ],
                 "objectives": ["hit"] }"#,
        )
        .unwrap();
        plan::compile(&def).unwrap()
    }

    fn minimal_build() -> BuildState {
        serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
    }

    fn filler_simdef(proc: ProcDef) -> SimDef {
        let mut actions = BTreeMap::new();
        actions.insert(
            "filler".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats: BTreeMap::new(),
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        let mut buffs = BTreeMap::new();
        buffs.insert(
            "proc_buff".to_string(),
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration: NumOrExpr::Num(0.5),
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
                contributions: Vec::new(),
                conditions: BTreeMap::new(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
            },
        );
        let mut procs = BTreeMap::new();
        procs.insert("spark".to_string(), proc);
        SimDef {
            swings: Default::default(),
            extra: Default::default(),
            defaults: Default::default(),
            resources: BTreeMap::new(),
            actions,
            buffs,
            procs,
            damage_objective: "hit".into(),
        }
    }

    fn filler_rotation() -> Rotation {
        Rotation {
            extra: Default::default(),
            rules: vec![Rule {
                interrupt: None,
                interrupt_if: None,
                interrupt_immediate: false,
                while_casting: false,
                extra: Default::default(),
                action: "filler".into(),
                when: None,
            }],
        }
    }

    // ==================================================================
    // P7b — expression-valued sim fields (`NumOrExpr`)
    //
    // Five fields accept a literal OR an expression: `BuffDef::duration`,
    // `ActionDef::cooldown`, the `cost`/`gain` amounts, and the
    // `ActionDamage::stats` values. What these tests pin is not "an
    // expression can be written" but WHEN each one is evaluated (the
    // instants table on `simdef::NumOrExpr`) and that a bad value fails
    // closed AT that instant.
    // ==================================================================

    /// A minimal `Plan` for the P7b fixtures: `hit = dmg`, plus a
    /// `bonus_dur` stat for the duration cases and a `hidden_stage`
    /// pipeline stage that is deliberately NOT an objective (used to prove
    /// stages stay invisible to expression-valued fields too).
    /// `toy_plan`'s crit machinery is irrelevant here — the question under
    /// test is WHEN a field's expression is evaluated, not what the damage
    /// formula does with the result.
    fn flat_plan() -> Plan {
        let def: GameDef = serde_json::from_str(
            r#"{ "stats": ["dmg", "bonus_dur"],
                 "pipeline": [ { "name": "hit", "expr": "dmg" },
                               { "name": "hidden_stage", "expr": "dmg * 2" } ],
                 "objectives": ["hit"] }"#,
        )
        .unwrap();
        plan::compile(&def).unwrap()
    }

    fn flat_build() -> BuildState {
        serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "bonus_dur": 2.0 } }"#).unwrap()
    }

    // ------------------------------------------------------------------
    // EXPR DURATION — evaluated at APPLICATION.
    //
    // Fixture: `filler` (1s cast) completes every second t=1..20. An
    // on_cast proc (chance 1, icd 10) applies `window`, whose duration is
    // `"2 + bonus_dur"`. On_cast procs roll at cast COMPLETE, so:
    //   t=1   icd clear → fire → apply, duration = 2 + 2 = 4 → expires t=5
    //   t=2..10  ICD-gated (icd_ready_at = 11), no roll banked
    //   t=11  fire → apply, duration 4 → expires t=15
    //   t=21  would be the next fire — past the 20s duration
    // uptime = (4 + 4) / 20 = 0.4
    // ------------------------------------------------------------------
    fn expr_duration_fixture(duration: NumOrExpr, icd: f64) -> (SimDef, Rotation) {
        let mut actions = BTreeMap::new();
        actions.insert(
            "filler".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats: BTreeMap::new(),
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        let mut buffs = BTreeMap::new();
        buffs.insert(
            "window".to_string(),
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration,
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
                contributions: Vec::new(),
                conditions: BTreeMap::new(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
            },
        );
        let mut procs = BTreeMap::new();
        procs.insert(
            "pulse".to_string(),
            ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnCast,
                chance: "1".into(),
                icd,
                apply_buff: Some("window".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            },
        );
        (
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            },
            Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                }],
            },
        )
    }

    // ------------------------------------------------------------------
    // EXPR COST — evaluated at cast start / at each affordability check.
    // `"20 + 10"` must behave EXACTLY as the literal 30. Hand-worked
    // cadence (mana max 100, regen 10/s, starting full, 1s cast, cost 30):
    //   t=0  100→70, completes t=1
    //   t=1   80→50, completes t=2
    //   t=2   60→30, completes t=3
    //   t=3   40→10, completes t=4
    //   t=4  mana 20 < 30 — starved from t=4, wake at 4 + 10/10 = 5
    //   t=5   30→0,  completes t=6
    //   t=6  mana 10 < 30 — starved from t=6, wake at 6 + 20/10 = 8
    //   t=8   30→0,  completes t=9
    //   t=9  starved from t=9,  wake t=11
    //   t=11  30→0,  completes t=12
    //   t=12 starved from t=12, wake t=14
    //   t=14  30→0,  completes t=15
    //   t=15 starved from t=15, wake t=17
    //   t=17  30→0,  completes t=18
    //   t=18 starved from t=18, wake t=20 = duration (no further cast)
    // 9 casts × 100 dmg = 900 over 20s = 45 dps.
    // starved = (5-4)+(8-6)+(11-9)+(14-12)+(17-15)+(20-18) = 1+2+2+2+2+2 = 11s
    // ------------------------------------------------------------------
    fn expr_cost_fixture(cost: NumOrExpr) -> (SimDef, Rotation) {
        let mut resources = BTreeMap::new();
        resources.insert(
            "mana".to_string(),
            ResourceDef {
                initial: None,
                extra: Default::default(),
                max: "100".into(),
                regen_per_sec: "10".into(),
            },
        );
        let mut cost_map = BTreeMap::new();
        cost_map.insert("mana".to_string(), cost);
        let mut actions = BTreeMap::new();
        actions.insert(
            "spender".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: cost_map,
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats: BTreeMap::new(),
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        (
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources,
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            },
            Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spender".into(),
                    when: None,
                }],
            },
        )
    }

    // ------------------------------------------------------------------
    // EXPR COOLDOWN — evaluated at cast start. `"5 + 5"` == literal 10.
    // Hand-worked: `nova` is instant (cast_time 0) with a 10s cooldown and
    // is the only rule, so it casts at t=0, the decision loop schedules a
    // wake at its cooldown-ready time, and it recasts at t=10. The wake at
    // t=20 lands exactly ON `duration`, where the run loop stops before
    // deciding again (see module docs on the `End` boundary):
    //   casts at t=0 and t=10 → 2 × 100 = 200 damage over 20s = 10 dps.
    // ------------------------------------------------------------------
    fn expr_cooldown_fixture(cooldown: NumOrExpr) -> (SimDef, Rotation) {
        let mut actions = BTreeMap::new();
        actions.insert(
            "nova".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("0".into()),
                segments: Vec::new(),
                cooldown,
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats: BTreeMap::new(),
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        (
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            },
            Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "nova".into(),
                    when: None,
                }],
            },
        )
    }

    // ------------------------------------------------------------------
    // EXPR GAIN — evaluated at CAST COMPLETE. `"50 + 50"` == literal 100.
    // Hand-worked (mana max 100, NO regen, starts full; `spender` costs
    // 100 and deals 100 damage, `generator` gains 100 on completion):
    //   t=0  spender (100→0), completes t=1
    //   t=1  mana 0 — spender unaffordable and unreachable (no regen), so
    //        the priority list falls through to generator, completing t=2
    //        and crediting +100 AT COMPLETION
    //   t=2  spender again … alternating forever
    // spends at t=0,2,4,…,18 → 10 casts × 100 = 1000 over 20s = 50 dps.
    // ------------------------------------------------------------------
    fn expr_gain_fixture(gain: NumOrExpr) -> (SimDef, Rotation) {
        let mut resources = BTreeMap::new();
        resources.insert(
            "mana".to_string(),
            ResourceDef {
                initial: None,
                extra: Default::default(),
                max: "100".into(),
                regen_per_sec: "0".into(),
            },
        );
        let mut cost_map = BTreeMap::new();
        cost_map.insert("mana".to_string(), NumOrExpr::Num(100.0));
        let mut gain_map = BTreeMap::new();
        gain_map.insert("mana".to_string(), gain);
        let mut actions = BTreeMap::new();
        actions.insert(
            "spender".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: cost_map,
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats: BTreeMap::new(),
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        actions.insert(
            "generator".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: BTreeMap::new(),
                gain: gain_map,
                damage: None,
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        (
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources,
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            },
            Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "spender".into(),
                        when: None,
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "generator".into(),
                        when: None,
                    },
                ],
            },
        )
    }

    // ------------------------------------------------------------------
    // EXPR damage.stats — evaluated at CAST COMPLETE (not at cast start).
    // `beam` is a 1s cast whose `dmg` override is `"time * 10"` and whose
    // `hits_per_use` is the expression `"2"`. Over a 5s fight the casts
    // COMPLETE at t=1,2,3,4,5 (the 5th starts at t=4 and completes exactly
    // at duration — see module docs on the `End` boundary), so:
    //   dmg per hit = 10, 20, 30, 40, 50   (× hits_per_use 2)
    //   total = 2 × (10+20+30+40+50) = 2 × 150 = 300 over 5s = 60 dps
    // Evaluated at cast START instead, `time` would read 0,1,2,3,4 and the
    // total would be 2 × 100 = 200 — the instant is what this pins.
    // ------------------------------------------------------------------
    /// A one-action fixture whose only variable is `damage.stats` — the
    /// counterpart of the `expr_{duration,cost,cooldown,gain}_fixture`
    /// helpers above.
    fn beam_fixture(stats: BTreeMap<String, NumOrExpr>) -> (SimDef, Rotation) {
        let mut actions = BTreeMap::new();
        actions.insert(
            "beam".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats,
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        (
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            },
            Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "beam".into(),
                    when: None,
                }],
            },
        )
    }

    // ══════════════════════════════════════════════════════════════════
    // P7c-T1 — the instance runtime: stacks and reapply policies.
    //
    // ONE toy base for every trajectory below, so the cadence is
    // hand-worked once, here:
    //
    //   plan     `hit = dmg * boost`, `boost` a PRODUCT bucket (Π(1+v/100))
    //            and `dmg` = 100 from the build. No events, no conditions
    //            — every hit's value is a pure function of the live stack
    //            count, which is the point.
    //   filler   cast_time 1, no cost/cooldown, always eligible (last
    //            rule) — one hit per second, hit N completing at t=N.
    //   charge_gen  cast_time 0, cooldown `gen_cooldown` (first rule) —
    //            casts at t=0 and then whenever its cooldown is up.
    //   charge   the buff under test: one contribution of +10 to `boost`,
    //            so k stacks read `boost = 1 + 10k/100` (NOT 1.1^k — a
    //            per-stack contribution scales its VALUE by the count,
    //            see `simdef::BuffDef`).
    //   charge_pulse  on_cast, chance `pulse_chance`, icd `pulse_icd`,
    //            apply_buff `charge`.
    //
    // Application cadence with `pulse_chance` = "1", `pulse_icd` = 2, and
    // `gen_cooldown` = 2 — the icd==cooldown trick, hand-traced:
    //   t=0  charge_gen completes (instant, first rule) → on_cast roll,
    //        icd clear → APPLY, icd_ready=2. filler then begins.
    //   t=1  filler completes → on_cast roll, 1 < 2 → gated.
    //   t=2  filler completes → on_cast roll, 2 >= 2 → APPLY,
    //        icd_ready=4; THEN the decision casts charge_gen (off
    //        cooldown at 2), whose own on_cast roll is now gated.
    //   … so exactly ONE application every 2s: t=0,2,4,…,18 in a 20s sim
    //   (the t=20 application lands exactly at the end and integrates to
    //   zero seconds).
    // Note the application at t=2 is physically the FILLER's on_cast, not
    // the generator's — the trick only fixes the CADENCE at the
    // generator's cooldown, which is all these pins need.
    // The icd==cooldown coincidence here is deliberate and STAYS after
    // P7d. This fixture is about STACKS, not about how a buff gets
    // applied; it reaches for a proc because until P7d that was the only
    // mechanism, and `ActionDef::apply_buff` cannot express its varying
    // `chance` in any case. Keeping it also keeps the PROC application
    // path covered — `mod action_scoped` pins the action path separately.
    // ══════════════════════════════════════════════════════════════════

    fn stack_plan() -> Plan {
        let def: GameDef = serde_json::from_str(
            r#"{ "stats": ["dmg"],
                 "conditions": ["focused"],
                 "buckets": { "boost": { "fold": "product" } },
                 "pipeline": [ { "name": "hit", "expr": "dmg * boost" },
                               { "name": "dot", "expr": "dmg * 0.5" } ],
                 "objectives": ["hit", "dot"] }"#,
        )
        .unwrap();
        plan::compile(&def).unwrap()
    }

    fn stack_build() -> BuildState {
        serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
    }

    /// The shared fixture described above. `charge` carries one `+10`
    /// contribution to the `boost` product bucket.
    fn stack_simdef(
        on_reapply: ReapplyPolicy,
        max_stacks: u32,
        buff_duration: f64,
        gen_cooldown: f64,
        pulse_chance: &str,
        pulse_icd: f64,
    ) -> SimDef {
        let mut actions = BTreeMap::new();
        actions.insert(
            "charge_gen".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("0".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(gen_cooldown),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: None,
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        actions.insert(
            "filler".to_string(),
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some("1".into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(0.0),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats: BTreeMap::new(),
                }),
                apply_buff: Vec::new(),
                effects: Vec::new(),
            },
        );
        let mut buffs = BTreeMap::new();
        buffs.insert(
            "charge".to_string(),
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration: NumOrExpr::Num(buff_duration),
                max_stacks,
                on_reapply,
                contributions: vec![Contribution {
                    bucket: "boost".into(),
                    value: 10.0,
                    event: None,
                    condition: None,
                }],
                conditions: BTreeMap::new(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
            },
        );
        let mut procs = BTreeMap::new();
        procs.insert(
            "charge_pulse".to_string(),
            ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnCast,
                chance: pulse_chance.into(),
                icd: pulse_icd,
                apply_buff: Some("charge".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            },
        );
        SimDef {
            swings: Default::default(),
            extra: Default::default(),
            defaults: Default::default(),
            resources: BTreeMap::new(),
            actions,
            buffs,
            procs,
            damage_objective: "hit".into(),
        }
    }

    fn stack_rotation() -> Rotation {
        Rotation {
            extra: Default::default(),
            rules: vec![
                Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "charge_gen".into(),
                    when: None,
                },
                Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                },
            ],
        }
    }

    fn twenty_second_dummy() -> Scenario {
        serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap()
    }

    /// Level-2 timeline mechanics: cadence, waiting, uptime, phases.
    mod timeline {
        use super::*;

        // ------------------------------------------------------------------
        // Keystone: EV timeline must reproduce Level-1's blended dps EXACTLY
        // when there's nothing for the timeline to add (no resource pressure,
        // no procs, a spammable 1s-cast action) — where the fidelity levels
        // overlap, they are REQUIRED to agree (design spec's "Testing"
        // section).
        // ------------------------------------------------------------------
        #[test]
        fn keystone_matches_level_1_exactly() {
            let plan = toy_plan();
            let build = toy_build();
            // Same single phase as plan.rs's `arena()`, but weight=10 — Level-2
            // reads phase weight as SECONDS, so this is a 10s fight.
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "arena", "weight": 10,
                       "uptimes": { "enraged": 0.5 },
                       "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();

            // Level-1 oracle: plan.evaluate's own dps (weight is irrelevant to
            // a single-phase scenario — it normalizes to 1.0 regardless).
            let mut scratch = plan.scratch();
            let level1_dps = plan.evaluate(&build, &scenario, &mut scratch).unwrap()[0];
            assert!(close(level1_dps, 282.15), "got {level1_dps}");

            let mut actions = BTreeMap::new();
            actions.insert(
                "spam".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spam".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            // Hand-worked: cast_time 1s, no cost/cooldown → one cast per
            // second, t=0..9 starting (10 starts), completing t=1..10 — the
            // 10th cast starts at t=9 and completes EXACTLY at duration=10,
            // and must still count (see module docs on the `End` boundary).
            // total_damage = 10 × 282.15 = 2821.5 ; dps = 2821.5 / 10 = 282.15.
            assert_eq!(report.actions["spam"].casts, 10);
            assert!(
                close(report.total.total_damage, 2821.5),
                "got {}",
                report.total.total_damage
            );
            assert!(close(report.total.duration, 10.0));
            assert!(
                close(report.total.dps, level1_dps),
                "got {}",
                report.total.dps
            );
            assert!(close(report.total.dps, 282.15), "got {}", report.total.dps);
        }

        // ------------------------------------------------------------------
        // Resource starvation: a 50-cost spender against 100 max / 10-per-sec
        // regen, starting full, cast_time 1s. Hand-worked cadence (see the
        // module docs' `settle_resource`/`mark_starved`/`clear_starved` for
        // the mechanics this traces):
        //   t=0  cast #1 (mana 100→50), completes t=1
        //   t=1  mana=60≥50, cast #2 (→10), completes t=2
        //   t=2  mana=20<50 — starved from t=2, wake at t=5 (20+10·3=50)
        //   t=5  cast #3 (→0), completes t=6
        //   t=6  mana=10<50 — starved from t=6, wake at t=10
        //   t=10 cast #4 (→0), completes t=11
        //   t=11 mana=10<50 — starved from t=11, wake at t=15
        //   t=15 cast #5 (→0), completes t=16
        //   t=16 mana=10<50 — starved from t=16, wake at t=20 = duration (no 6th cast)
        // 5 casts in 20s; starved seconds = (5-2)+(10-6)+(15-11)+(20-16) = 3+4+4+4 = 15.
        // ------------------------------------------------------------------
        #[test]
        fn resource_starvation_cadence_is_hand_worked() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "pipeline": [ { "name": "hit", "expr": "dmg" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let mut resources = BTreeMap::new();
            resources.insert(
                "mana".to_string(),
                ResourceDef {
                    initial: None,
                    extra: Default::default(),
                    max: "100".into(),
                    regen_per_sec: "10".into(),
                },
            );
            let mut cost = BTreeMap::new();
            cost.insert("mana".to_string(), NumOrExpr::Num(50.0));
            let mut actions = BTreeMap::new();
            actions.insert(
                "spender".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost,
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources,
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spender".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["spender"].casts, 5);
            assert!(
                close(report.total.total_damage, 500.0),
                "got {}",
                report.total.total_damage
            );
            assert!(close(report.total.dps, 25.0), "got {}", report.total.dps);
            assert!(
                close(report.resources["mana"].time_starved, 15.0),
                "got {}",
                report.resources["mana"].time_starved
            );
        }

        // ------------------------------------------------------------------
        // Computed buff uptime: an on_cast proc (chance 1, icd 10) applies a
        // 4s buff (+25% indep, on top of the toy build's own indep=1.10 →
        // 1.10×1.25=1.375 while active). A cooldown-10/instant "empower"
        // action feeds the proc; a cooldown-0/cast_time-1 "filler" spams
        // in between. Because empower's cooldown (10) exactly matches the
        // proc's icd (10) and empower always wins priority the instant it's
        // off cooldown, the buff applies at EXACTLY t=0 and t=10 — windows
        // [0,4) and [10,14) — matching the plan's "applications at t=0,10"
        // pin regardless of which action's completion coincidentally rolls
        // the proc at each instant (see module docs on the accumulator).
        //   uptime = (4+4)/20 = 0.4
        // Per-hit dps: indep scales the WHOLE branch-weighted EV linearly
        // (it's a plain multiplier in both crit/no-crit branches), so
        //   dps_active = dps_inactive × (1.375/1.10) = 282.15 × 1.25 = 352.6875
        // (282.15 is the SAME keystone pin: arena, enraged=0.5, dr=20%).
        // Filler completes every second t=1..20 (same cadence as keystone).
        // Active windows land on completions t=1,2,3 and t=11,12,13 (buff
        // expires exactly ON t=4/t=14, and BuffExpire is scheduled BEFORE
        // that instant's filler completion — see module docs' seq tie-break
        // — so t=4/t=14 land INACTIVE): 6 active, 14 inactive.
        //   total_damage = 6×352.6875 + 14×282.15 = 2116.125 + 3950.1 = 6066.225
        // ------------------------------------------------------------------
        #[test]
        fn computed_buff_uptime_is_hand_worked() {
            let plan = toy_plan();
            let build = toy_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "arena", "weight": 20,
                       "uptimes": { "enraged": 0.5 },
                       "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "empower".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(10.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "power_up".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(4.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: vec![crate::build::Contribution {
                        bucket: "indep".into(),
                        value: 25.0,
                        event: None,
                        condition: None,
                    }],
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "empower_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 10.0,
                    apply_buff: Some("power_up".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "empower".into(),
                        when: None,
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "filler".into(),
                        when: None,
                    },
                ],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["empower"].casts, 2);
            assert_eq!(report.actions["filler"].casts, 20);
            assert!(
                close(report.buffs["power_up"].uptime, 0.4),
                "got {}",
                report.buffs["power_up"].uptime
            );
            assert!(
                close(report.total.total_damage, 6066.225),
                "got {}",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // Waiting is modeled: the rotation's only rule needs `buff.x == 1`,
        // and nothing in this SimDef ever applies buff `x` (no proc
        // references it) — the rule is permanently ineligible, there is
        // nothing to compute a wake for (a `when` predicate isn't solvable
        // like linear regen), so the sim must idle straight to `duration`
        // rather than loop forever.
        // ------------------------------------------------------------------
        #[test]
        fn waiting_is_modeled_and_terminates() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "pipeline": [ { "name": "hit", "expr": "dmg" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let mut buffs = BTreeMap::new();
            buffs.insert(
                "x".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(4.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut actions = BTreeMap::new();
            actions.insert(
                "a".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "a".into(),
                    when: Some("buff.x == 1".into()),
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            // This call must RETURN (the test would hang/timeout otherwise) —
            // that itself is the "no infinite loop" proof.
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["a"].casts, 0);
            assert!(close(report.total.total_damage, 0.0));
            assert!(close(report.total.dps, 0.0));
            assert!(close(report.total.duration, 20.0));
        }

        // ------------------------------------------------------------------
        // C1 (P6 review): an action with `cast_time` 0, `cooldown` 0.0, and no
        // cost at all (permanently payable) is chosen, completes instantly,
        // and is immediately eligible again — nothing in this config ever
        // advances `self.time`, so `attempt_decision`'s instant-chain loop
        // (see its doc comment) would spin forever pre-fix. This config has NO
        // FINITE dps to compute (the rotation legitimately wants to cast
        // `instant_nop` infinitely many times at t=0), so the correct/only
        // sound behavior is failing closed, not returning any number.
        //
        // RED evidence (recorded, not merely asserted): with the
        // `instant_chain`/`INSTANT_CHAIN_LIMIT` guard in `attempt_decision`
        // temporarily reverted to the pre-fix `continue`-only loop, `timeout
        // 30 cargo test -p rtce instant_cast_livelock_fails_closed` TIMES OUT
        // (exit 124, no test output — the process is still spinning inside
        // `attempt_decision` after 30s) rather than the test completing either
        // way; restoring the guard makes it pass in well under a second. See
        // this task's commit message for the literal transcript.
        // ------------------------------------------------------------------
        #[test]
        fn instant_cast_livelock_fails_closed() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "instant_nop".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "instant_nop".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let err = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).expect_err(
                "zero cast_time + zero cooldown + free cost must fail closed, not hang",
            );
            assert!(
                err.what.contains("instant_nop"),
                "error must name the offending action, got: {}",
                err.what
            );
        }

        // ------------------------------------------------------------------
        // Condition precedence: a buff drives `enraged=1.0` while active,
        // winning over the scenario's static `enraged=0.4` (spec precedence
        // rule). Same empower/filler/icd-10 cadence as the buff-uptime test
        // above, so the SAME window layout applies: active windows [0,4) and
        // [10,14), 6 active completions / 14 inactive, uptime 0.4.
        //   dps(enraged=1.0), dr=20%:
        //     additive_nc=60→×1.60 ; additive_crit=90→×1.90
        //     hit_nc=150×1.60×1×1.10=264 ; hit_crit=150×1.90×2.25×1.10=705.375
        //     EV=0.75×264+0.25×705.375=374.34375 ; dps=×0.8=299.475
        //   dps(enraged=0.4), dr=20%:
        //     additive_nc=48→×1.48 ; additive_crit=78→×1.78
        //     hit_nc=150×1.48×1.10=244.2 ; hit_crit=150×1.78×2.25×1.10=660.825
        //     EV=0.75×244.2+0.25×660.825=348.35625 ; dps=×0.8=278.685
        // Computed condition uptime: buff active 8/20=0.4 of the time (value
        // 1.0), inactive 0.6 of the time (value 0.4, the static uptime):
        //   0.4×1.0 + 0.6×0.4 = 0.64
        // ------------------------------------------------------------------
        #[test]
        fn condition_precedence_buff_wins_while_active() {
            let plan = toy_plan();
            let build = toy_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "arena", "weight": 20,
                       "uptimes": { "enraged": 0.4 },
                       "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();

            // Independent oracle: the two per-hit values, via the SAME public
            // `Plan::evaluate` used by Level-1 — no dependency on the sim's
            // own internals for these two numbers.
            let active_phase: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "p", "weight": 1,
                       "uptimes": { "enraged": 1.0 }, "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();
            let inactive_phase: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "p", "weight": 1,
                       "uptimes": { "enraged": 0.4 }, "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();
            let mut scratch = plan.scratch();
            let active_val = plan.evaluate(&build, &active_phase, &mut scratch).unwrap()[0];
            let inactive_val = plan
                .evaluate(&build, &inactive_phase, &mut scratch)
                .unwrap()[0];
            assert!(close(active_val, 299.475), "got {active_val}");
            assert!(close(inactive_val, 278.685), "got {inactive_val}");

            let mut actions = BTreeMap::new();
            actions.insert(
                "empower".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(10.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut conditions = BTreeMap::new();
            conditions.insert("enraged".to_string(), 1.0);
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "enrage_window".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(4.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions,
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "empower_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 10.0,
                    apply_buff: Some("enrage_window".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "empower".into(),
                        when: None,
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "filler".into(),
                        when: None,
                    },
                ],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert!(
                close(report.condition_uptime["enraged"], 0.64),
                "got {}",
                report.condition_uptime["enraged"]
            );
            let expected_total = 6.0 * active_val + 14.0 * inactive_val;
            assert!(
                close(report.total.total_damage, expected_total),
                "got {} expected {expected_total}",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // Phase boundary (own construction): two phases with different
        // enemy_dr/enraged, boundary deliberately off any cast-completion
        // integer second (10.5) so there's no same-instant tie to reason
        // about. Same spammable cast_time-1 action as the keystone test.
        //   Phase A (weight 10.5, dr=20%, enraged=0.5): completions t=1..10
        //     use phase A's per-hit value 282.15 (the keystone pin) — 10 casts.
        //   Phase B (weight 9.5, dr=0%, enraged=1.0): completions t=11..20
        //     use phase B's per-hit value 374.34375 (plan.rs's
        //     `phase_blending_weights_normalize` phase-b pin) — 10 casts.
        //   total_damage = 10×282.15 + 10×374.34375 = 2821.5 + 3743.4375 = 6564.9375
        //   duration = 10.5 + 9.5 = 20
        // ------------------------------------------------------------------
        #[test]
        fn phase_boundary_blends_two_phases() {
            let plan = toy_plan();
            let build = toy_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [
                      { "name": "a", "weight": 10.5, "uptimes": { "enraged": 0.5 },
                        "stats": { "enemy_dr": 20.0 } },
                      { "name": "b", "weight": 9.5, "uptimes": { "enraged": 1.0 } } ] }"#,
            )
            .unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "spam".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spam".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["spam"].casts, 20);
            assert!(
                close(report.phases[0].total_damage, 2821.5),
                "got {}",
                report.phases[0].total_damage
            );
            assert!(
                close(report.phases[1].total_damage, 3743.4375),
                "got {}",
                report.phases[1].total_damage
            );
            assert!(
                close(report.total.total_damage, 6564.9375),
                "got {}",
                report.total.total_damage
            );
            assert!(close(report.total.duration, 20.0));
        }
    }

    /// The fight horizon: what happens to events scheduled at exactly
    /// `t == duration` (P7b review — see [`Sim::run_loop`]'s doc comment
    /// for the rule these pin).
    mod horizon {
        use super::*;

        /// `filler`: 1s cast, spammed, applying a `refresh` buff of the
        /// given duration at each cast complete. Nothing here reads the
        /// buff — it exists purely to put a `BuffExpire` on the heap.
        fn horizon_fixture(buff_duration: f64) -> (SimDef, Rotation) {
            let mut actions = BTreeMap::new();
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: vec!["window".into()],
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "window".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(buff_duration),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            (
                SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs: BTreeMap::new(),
                    damage_objective: "hit".into(),
                },
                Rotation {
                    extra: Default::default(),
                    rules: vec![Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "filler".into(),
                        when: None,
                    }],
                },
            )
        }

        // ------------------------------------------------------------------
        // A cast completing AT the horizon counts — and keeps counting when
        // a `BuffExpire` happens to land on the same instant.
        //
        // Hand-worked cadence (10s fight, 1s cast, spammed from t=0): casts
        // complete at t=1,2,…,10 — TEN of them, the tenth landing exactly on
        // the horizon. Each completion refreshes `window`, so the buff's
        // pending expiry is always `(last cast) + buff_duration`; a stale
        // event from application `k` sits on the heap at `k + duration` and
        // no-ops when popped (generation cancel).
        //
        // What each `buff_duration` puts at t=10 alongside `CastComplete`:
        //   2   → BuffExpire(10) from the t=8 application (stale at t=9)
        //   5   → BuffExpire(10) from the t=5 application (stale at t=6)
        //   9   → BuffExpire(10) from the t=1 application (stale at t=2)
        //   9.5 → nothing: expiries land at 10.5, 11.5, … — never at 10
        //
        // In all four cases the tenth cast completes at t=10 and must be
        // credited: 10 casts × 100 dmg = 1000 over 10s = 100 dps.
        //
        // Before the horizon drain this returned NINE casts for 2/5/9 (the
        // `BuffExpire` carried the lower `seq`, so it popped first, and the
        // loop broke on `time >= duration` before ever reaching the
        // `CastComplete`) and TEN for 9.5 — silent, order-dependent damage
        // loss decided by a heap tie-break.
        // ------------------------------------------------------------------
        #[test]
        fn cast_completing_at_the_horizon_counts_even_when_a_buff_expires_there() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();

            for buff_duration in [2.0, 5.0, 9.0, 9.5] {
                let (simdef, rotation) = horizon_fixture(buff_duration);
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

                assert_eq!(
                    report.actions["filler"].casts, 10,
                    "buff duration {buff_duration}"
                );
                assert!(
                    close(report.total.total_damage, 1000.0),
                    "buff duration {buff_duration}: got {}",
                    report.total.total_damage
                );
                assert!(
                    close(report.total.dps, 100.0),
                    "buff duration {buff_duration}: got {}",
                    report.total.dps
                );
            }
        }

        // ------------------------------------------------------------------
        // A ZERO-WEIGHT FINAL PHASE puts a `PhaseBoundary` on the horizon,
        // and the drain makes that instant's ordering OBSERVABLE for the
        // first time. This pins what it currently does.
        //
        // Fixture: phases `[main: 10, epilogue: 0]`, so `duration` is 10 and
        // the boundary into `epilogue` is scheduled at exactly t=10. A 1s
        // `filler` is spammed, so casts complete at t=1,2,…,10. `epilogue`
        // overrides `dmg` to 250 (vs the build's 100), which makes "which
        // phase's effective state did the 10th cast measure under?" visible
        // in the damage number rather than only in the attribution.
        //
        // Both events sit at t=10. The boundary was scheduled during
        // `Sim::new` (phase weights are static config), the `CastComplete`
        // at t=9 by `begin_cast` — so the boundary holds the far lower `seq`
        // and resolves FIRST. Therefore:
        //   main     = casts at t=1..9  = 9 × 100 =  900, dps 900/10 = 90
        //   epilogue = the t=10 cast    = 1 × 250 =  250, dps 0.0
        //              (weight 0 — `PhaseReport::dps` guards the divide)
        //   total    =                              1150 over 10s = 115 dps
        //   casts    = 10
        //
        // The attribution follows the `seq` rule and nothing else: it is a
        // CONSEQUENCE of draining the horizon in scheduling order, not a
        // designed choice about what a zero-width phase should own. Pinned
        // so that a future phase wanting different attribution has to change
        // this number deliberately instead of drifting into it. (P8d made
        // the other attribution AVAILABLE rather than changing this one:
        // under `defaults.event_order: "completions_first"` the completion
        // outranks the boundary and the cell flips to 1000 / 0 by design —
        // `mod event_order`'s
        // `a_zero_weight_final_phase_cast_flips_to_the_old_phase_under_completions_first`.
        // THIS pin is the `scheduled` cell, and stays.)
        //
        // Also discriminating for the drain itself: before it, the boundary
        // popped first and the loop broke, dropping the 10th cast entirely
        // (9 casts, 900 total, epilogue 0).
        // ------------------------------------------------------------------
        #[test]
        fn a_zero_weight_final_phase_takes_the_horizon_cast_by_the_seq_rule() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "main", "weight": 10 },
                                 { "name": "epilogue", "weight": 0,
                                   "stats": { "dmg": 250.0 } } ] }"#,
            )
            .unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["filler"].casts, 10);
            // The boundary resolved BEFORE the cast: the 10th cast is
            // measured under `epilogue` (250, not 100) and credited to it.
            assert!(
                close(report.phases[0].total_damage, 900.0),
                "main: got {}",
                report.phases[0].total_damage
            );
            assert!(
                close(report.phases[0].dps, 90.0),
                "got {}",
                report.phases[0].dps
            );
            assert!(
                close(report.phases[1].total_damage, 250.0),
                "epilogue: got {}",
                report.phases[1].total_damage
            );
            // Weight 0 — the report guards the divide rather than emitting inf.
            assert_eq!(report.phases[1].duration, 0.0);
            assert!(
                close(report.phases[1].dps, 0.0),
                "got {}",
                report.phases[1].dps
            );
            assert!(
                close(report.total.total_damage, 1150.0),
                "got {}",
                report.total.total_damage
            );
            assert!(close(report.total.dps, 115.0), "got {}", report.total.dps);
        }

        /// `main` (10s) followed by `n` zero-weight phases — every one of
        /// their boundaries is scheduled at construction, at exactly
        /// `acc == duration == 10`, so `n` controls how many events pile
        /// onto the horizon instant.
        fn trailing_zero_weight_phases(n: usize) -> Scenario {
            let mut phases = String::from(r#"{ "name": "main", "weight": 10 }"#);
            for i in 0..n {
                phases.push_str(&format!(r#", {{ "name": "z{i}", "weight": 0 }}"#));
            }
            serde_json::from_str(&format!(r#"{{ "phases": [ {phases} ] }}"#)).unwrap()
        }

        // ------------------------------------------------------------------
        // The horizon drain's fail-closed bound, on the one case a CONFIG can
        // actually reach.
        //
        // `Sim::new` schedules every inter-phase boundary upfront, and a
        // TRAILING ZERO-WEIGHT phase's boundary lands at `acc == duration`.
        // So `n` trailing zero-weight phases put `n` `PhaseBoundary` events
        // on the horizon, and the drain — which must process every event at
        // `duration` — walks all of them. Past `HORIZON_DRAIN_LIMIT` it fails
        // closed instead of grinding.
        //
        // Note what this case is NOT: those boundaries were all scheduled at
        // construction. Nothing rescheduled anything, which is why the error
        // text names the pile-up as the likely cause rather than accusing an
        // effect of re-arming itself. The doc comment on the constant
        // originally claimed this bound was UNREACHABLE — it named
        // `handle_buff_expire` as the only same-instant scheduler and missed
        // `Sim::new` entirely. This test is that claim's correction.
        //
        // Two-sided on purpose: at the limit the run must still SUCCEED (a
        // bound that fires early would silently cap legitimate scenarios), and
        // past it must fail closed naming the phase.
        //
        // RED evidence (recorded, not merely asserted): with the
        // `horizon_events`/`HORIZON_DRAIN_LIMIT` block in `run_loop` deleted
        // outright — counter, check, and `horizon_drain_error` call — the
        // `expect_err` arm fails with "the drain must fail closed ... got a
        // report", while every other test in the crate stays green. That is
        // the surviving mutation this test kills; see the commit message for
        // the transcript.
        // ------------------------------------------------------------------
        #[test]
        fn too_many_zero_weight_phases_at_the_horizon_fails_closed() {
            let plan = minimal_plan();
            let build = minimal_build();

            let mut actions = BTreeMap::new();
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            // AT the bound: `HORIZON_DRAIN_LIMIT` boundaries plus the 10th
            // cast's own `CastComplete`. The counter increments once per
            // horizon event and trips on `> LIMIT`, so exactly `LIMIT` events
            // must still run — and the 10 casts must all be there, since the
            // whole point of the drain is that the horizon cast counts.
            let at_limit = HORIZON_DRAIN_LIMIT as usize - 1;
            let scenario = trailing_zero_weight_phases(at_limit);
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected)
                .expect("at the bound the drain must still complete");
            assert_eq!(report.actions["filler"].casts, 10);
            assert!(
                close(report.total.total_damage, 1000.0),
                "got {}",
                report.total.total_damage
            );

            // PAST the bound: one more boundary than the drain will take.
            let scenario = trailing_zero_weight_phases(HORIZON_DRAIN_LIMIT as usize + 5);
            // `let else` rather than `expect_err`: the Ok payload is a
            // `SimReport` carrying 10,006 `PhaseReport`s, and `expect_err`
            // would `Debug`-print all of it into the failure output.
            let Err(err) = run(&plan, &sim_plan, &build, &scenario, Mode::Expected) else {
                panic!("the drain must fail closed past its bound, got a report");
            };
            // Names the offending PHASE, not just the event variant.
            assert!(
                err.what.contains("phase boundary into `z"),
                "error must name the phase boundary that piled up, got: {}",
                err.what
            );
            assert!(
                err.what.contains("horizon"),
                "error must say where it happened, got: {}",
                err.what
            );
            // And must NOT misdiagnose: nothing rescheduled anything here.
            assert!(
                err.what.contains("zero-weight phases"),
                "error must name the pile-up as a likely cause, got: {}",
                err.what
            );
        }
    }

    /// Procs — the EV accumulator, its ICD hard gate, and Monte Carlo.
    mod procs {
        use super::*;

        // ------------------------------------------------------------------
        // EV accumulator, ICD 0: chance 0.3/hit, 1 hit/s, 10 hits. Hand-worked
        // (acc starts 0, `-=1.0` on every crossing, `>=1.0` fires):
        //   hit1 .3  hit2 .6  hit3 .9  hit4 1.2→FIRE(.2)  hit5 .5  hit6 .8
        //   hit7 1.1→FIRE(.1)  hit8 .4  hit9 .7  hit10 1.0→FIRE(.0)
        // Exactly 3 fires, at hits 4, 7, 10.
        // ------------------------------------------------------------------
        #[test]
        fn ev_accumulator_fractional_chance_fires_at_hand_worked_hit_indices() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();
            let simdef = filler_simdef(ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnHit,
                chance: "0.3".into(),
                icd: 0.0,
                apply_buff: Some("proc_buff".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            });
            let sim_plan = sim_compile(&plan, &simdef, &filler_rotation()).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["filler"].casts, 10);
            assert_eq!(
                report.proc_counts["spark"], 3,
                "got {:?}",
                report.proc_counts
            );
        }

        // ------------------------------------------------------------------
        // EV accumulator, ICD as a HARD GATE (P6 review/I1 — re-derived from
        // the pre-fix `ev_accumulator_deferred_fire_during_icd_is_hand_worked`,
        // same chance (0.3/hit), cadence (1 hit/s), and icd (4.0), NEW
        // semantics: while `now < icd_ready_at`, a qualifying hit contributes
        // NOTHING to `acc` — no accumulation, no crossing, no deferred fire.
        // Hand-worked:
        //   hit1 t=1: now(1)>=icd_ready(0) → acc=.3
        //   hit2 t=2: acc=.6
        //   hit3 t=3: acc=.9
        //   hit4 t=4: acc=1.2 → FIRE (now=4>=icd_ready=0) → acc=.2, icd_ready=8
        //   hit5 t=5: now(5)<icd_ready(8) → GATED, acc untouched (.2)
        //   hit6 t=6: GATED (.2)
        //   hit7 t=7: GATED (.2)
        //   hit8 t=8: now(8)>=icd_ready(8) → acc=.2+.3=.5
        //   hit9 t=9: acc=.5+.3=.8
        //   hit10 t=10: acc=.8+.3=1.1 → FIRE (now=10>=icd_ready=8) → acc=.1,
        //         icd_ready=14
        // Exactly 2 fires — AT t=4 and t=10 (not t=8, as the pre-fix
        // accumulate-through-ICD-plus-deferral semantics landed the second
        // fire; the count alone (2) doesn't distinguish the two semantics,
        // only the TIMING does — see the `proc_buff` uptime assertion below).
        //
        // Mutation-check (recorded, not just asserted): restoring the old
        // accumulate-through/deferred-fire branch in `roll_procs_ev` while
        // keeping this test's NEW expectations makes `buff_uptime["proc_buff"]`
        // read `0.1` (old semantics' fire lands at t=8, a full window inside
        // `duration=10`) instead of the `0.05` this test now pins — i.e. this
        // test FAILS under the old semantics, proving it still distinguishes
        // them post-re-derivation.
        //
        // `proc_buff`'s duration (0.5s) makes the TIMING observable: the t=4
        // fire's window [4, 4.5) is entirely inside `duration=10` and counts
        // in full (0.5s); the t=10 fire's window [10, 10.5) is entirely AFTER
        // the sim ends (fires exactly AT `duration`), so `finalize` credits it
        // ZERO active seconds. One full 0.5s window → uptime 0.5/10 = 0.05.
        // ------------------------------------------------------------------
        #[test]
        fn ev_accumulator_icd_gate_discards_hits_during_icd_is_hand_worked() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();
            let simdef = filler_simdef(ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnHit,
                chance: "0.3".into(),
                icd: 4.0,
                apply_buff: Some("proc_buff".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            });
            let sim_plan = sim_compile(&plan, &simdef, &filler_rotation()).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["filler"].casts, 10);
            assert_eq!(
                report.proc_counts["spark"], 2,
                "got {:?} — hits at t=4 and t=10 fire; hits gated by ICD (t=5..7) \
                 must contribute nothing",
                report.proc_counts
            );
            assert!(
                close(report.buffs["proc_buff"].uptime, 0.05),
                "got {} — the second fire must land at hit10 (t=10, == duration, \
                 truncating its 0.5s window to zero), not hit8 (t=8, which would \
                 read 0.1 — that's the pre-fix accumulate-through-ICD behavior)",
                report.buffs["proc_buff"].uptime
            );
        }

        // ------------------------------------------------------------------
        // I1 regression: EV vs MC agreement in the ICD-BOUND regime (chance
        // 0.3/hit, 1 hit/s cadence, icd 5.0, 200s) — the exact case the
        // pre-publish review flagged: the pre-fix "accumulate through ICD,
        // defer one fire" semantics measured EV=40 vs MC mean≈27 here (+48%),
        // because it kept banking qualifying-hit mass through the whole ICD
        // window instead of discarding it the way MC's hard gate does.
        //
        // Hand-worked EV count under the NEW (hard-gate) semantics: after a
        // fire at `t_fire`, `icd_ready_at = t_fire + 5`, so hits at
        // `t_fire+1..+4` are gated out (4 gated hits — the gate reopens
        // exactly ON the hit at `t_fire+5`, where `now < icd_ready_at` is
        // false), and accumulation resumes from the LEFTOVER `acc` the
        // previous fire left behind (`acc -= 1.0`, never reset to `0.0`).
        // Tracking that leftover `L` across fires (`k` = hits needed past the
        // gate to reach `1.0` = `ceil((1-L)/0.3)`, next leftover
        // `L' = L + 0.3k - 1.0`, gap from one fire to the next = `4 + k`):
        //   L=0.0 (start)  k=4  gap=4  → fire1 @ t=4,  L'=0.2
        //   L=0.2          k=3  gap=7  → fire2 @ t=11, L'=0.1
        //   L=0.1          k=3  gap=7  → fire3 @ t=18, L'=0.0
        //   L=0.0          k=4  gap=8  → fire4 @ t=26, L'=0.2   (cycle repeats:
        //     L walks 0.0→0.2→0.1→0.0 every 3 fires / 22s, average interval
        //     22/3 ≈ 7.333s/fire, i.e. ≈0.1364 fires/s)
        // 200s × 3/22 ≈ 27.27 expected fires; walking the exact recurrence out
        // to `duration=200` (fire1 @ t=4 through the 27th fire @ t=194, with
        // no 28th fire landing before t=200 — the next would be at t=201 or
        // t=202) lands EXACTLY 27, matching the reviewer's independently
        // measured MC mean (≈27) almost exactly — this is what "the two modes
        // now agree, including where the old ones didn't" looks like
        // numerically.
        // ------------------------------------------------------------------
        #[test]
        fn ev_procs_match_mc_in_icd_bound_regime_regression() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 200 } ] }"#)
                    .unwrap();
            let simdef = filler_simdef(ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnHit,
                chance: "0.3".into(),
                icd: 5.0,
                apply_buff: Some("proc_buff".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            });
            let sim_plan = sim_compile(&plan, &simdef, &filler_rotation()).unwrap();

            let ev = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            assert_eq!(ev.actions["filler"].casts, 200);
            assert_eq!(
                ev.proc_counts["spark"], 27,
                "got {:?} — hand-worked recurrence above says 27 (pre-fix semantics \
                 gave 40, +48% vs MC's ≈27)",
                ev.proc_counts
            );

            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &scenario,
                Mode::MonteCarlo {
                    iterations: 2_000,
                    seed: 20260722,
                },
            )
            .unwrap();
            let mc_count = mc.proc_counts["spark"] as f64;
            let rel_err = (mc_count - 27.0).abs() / 27.0;
            assert!(
                rel_err < 0.15,
                "mc mean proc count {mc_count} vs ev count 27, relative error {rel_err} \
                 — pre-fix this regime measured EV=40 vs MC≈27 (+48%)"
            );
        }

        // ------------------------------------------------------------------
        // EV `on_crit` weighting: `toy_plan`'s "crit" event at crit_chance=25
        // (0.25 probability). A crit-triggered proc at chance 1.0/icd 0.0
        // therefore accumulates 1.0×0.25 = 0.25 per hit (the EV-consistent
        // choice this task pins — see `roll_procs_ev`'s doc comment).
        // 10 hits (same 1s cadence as the keystone test): acc = i×0.25,
        // crossing exactly at hit 4 (1.0) and hit 8 (2.0) — both exact in
        // binary (0.25 = 2⁻²) so there is no floating-point ambiguity about
        // which hit crosses. Exactly 2 fires.
        // ------------------------------------------------------------------
        #[test]
        fn ev_on_crit_weights_by_crit_probability() {
            let plan = toy_plan();
            let build = toy_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "spam".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "proc_buff".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(0.5),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "crit_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCrit,
                    chance: "1".into(),
                    icd: 0.0,
                    apply_buff: Some("proc_buff".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spam".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["spam"].casts, 10);
            assert_eq!(
                report.proc_counts["crit_proc"], 2,
                "got {:?}",
                report.proc_counts
            );
        }

        // ------------------------------------------------------------------
        // The EV crit weight reads `eff_crit`, a stage BEFORE the branched
        // `hit` (eff_crit = crit_base * 2 = 50 → p = 0.5): 10 hits at
        // weight 0.5 with a chance-1, icd-0 `on_crit` proc cross whole
        // fires at hits 2, 4, 6, 8, 10 → exactly 5. Contrast (input
        // mutation): chance `crit_base / 100` (p = 0.25) → exactly 2, the
        // `ev_on_crit_weights_by_crit_probability` figure.
        // ------------------------------------------------------------------
        #[test]
        fn ev_on_crit_weight_reads_a_stage_derived_crit_chance() {
            let fires = |chance: &str| -> u64 {
                let def: GameDef = serde_json::from_value(serde_json::json!({
                    "stats": ["crit_base"],
                    "events": { "crit": { "chance": chance, "factor": "2" } },
                    "pipeline": [
                        { "name": "eff_crit", "expr": "crit_base * 2" },
                        { "name": "hit", "expr": "100 * event_factors", "branched": true }
                    ],
                    "objectives": ["hit"]
                }))
                .unwrap();
                let plan = plan::compile(&def).unwrap();
                let build: BuildState =
                    serde_json::from_str(r#"{ "stats": { "crit_base": 25.0 } }"#).unwrap();
                let scenario: Scenario =
                    serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#)
                        .unwrap();
                let mut actions = BTreeMap::new();
                actions.insert(
                    "spam".to_string(),
                    ActionDef {
                        gcd: None,
                        crit_rolls: None,
                        travel: None,
                        free_cast_procs: false,
                        extra: Default::default(),
                        measure: None,
                        cast_time: Some("1".into()),
                        segments: Vec::new(),
                        cooldown: NumOrExpr::Num(0.0),
                        cost: BTreeMap::new(),
                        gain: BTreeMap::new(),
                        damage: Some(ActionDamage {
                            extra: Default::default(),
                            stats: BTreeMap::new(),
                        }),
                        apply_buff: Vec::new(),
                        effects: Vec::new(),
                    },
                );
                let mut buffs = BTreeMap::new();
                buffs.insert(
                    "proc_buff".to_string(),
                    BuffDef {
                        extra: Default::default(),
                        ev_uptime: Default::default(),
                        duration: NumOrExpr::Num(0.5),
                        max_stacks: 1,
                        on_reapply: ReapplyPolicy::Refresh,
                        contributions: Vec::new(),
                        conditions: BTreeMap::new(),
                        tick_objective: None,
                        bank: None,
                        gather: None,
                        periodic: None,
                    },
                );
                let mut procs = BTreeMap::new();
                procs.insert(
                    "crit_proc".to_string(),
                    ProcDef {
                        extra: Default::default(),
                        rolls: None,
                        seen: None,
                        trigger: Trigger::OnCrit,
                        chance: "1".into(),
                        icd: 0.0,
                        apply_buff: Some("proc_buff".into()),
                        effects: Vec::new(),
                        cast_action: None,
                        actions: None,
                    },
                );
                let simdef = SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs,
                    damage_objective: "hit".into(),
                };
                let rotation = Rotation {
                    extra: Default::default(),
                    rules: vec![Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "spam".into(),
                        when: None,
                    }],
                };
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
                report.proc_counts["crit_proc"]
            };
            assert_eq!(fires("eff_crit / 100"), 5);
            assert_eq!(fires("crit_base / 100"), 2);
        }

        // ------------------------------------------------------------------
        // `CompiledEffect::CastAction`: an `on_cast` proc (chance 1, icd 0) fires
        // a free "nuke" cast (instant, no cost/cooldown) on every one of
        // "trigger"'s 5 casts (1s cast time, 5s scenario → completions at
        // t=1..5). `free_cast`'s documented scope: gains + damage only, no
        // cost/cooldown paid, no further proc rolls. nuke's damage is the
        // bare `dmg=100` stat (minimal_plan's `hit = dmg`), hits_per_use
        // defaulting to 1 — so nuke's total damage = 5 × 100 = 500.
        // ------------------------------------------------------------------
        #[test]
        fn proc_effect_cast_action_fires_a_free_instant_cast() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5 } ] }"#).unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "trigger".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            actions.insert(
                "nuke".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "free_nuke".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 0.0,
                    apply_buff: None,
                    effects: Vec::new(),
                    cast_action: Some("nuke".into()),
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs,
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "trigger".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["trigger"].casts, 5);
            assert_eq!(report.actions["nuke"].casts, 5);
            assert!(
                close(report.actions["nuke"].damage, 500.0),
                "got {}",
                report.actions["nuke"].damage
            );
            assert_eq!(report.proc_counts["free_nuke"], 5);
        }

        // ------------------------------------------------------------------
        // Monte Carlo determinism: the SAME seed, run twice, must produce a
        // BYTE-IDENTICAL serialized `SimReport` — the whole reproducibility
        // contract `Mode::MonteCarlo` exists to provide.
        // ------------------------------------------------------------------
        #[test]
        fn monte_carlo_same_seed_twice_is_byte_identical() {
            let plan = toy_plan();
            let build = toy_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "arena", "weight": 10,
                       "uptimes": { "enraged": 0.5 },
                       "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();
            let mut actions = BTreeMap::new();
            actions.insert(
                "spam".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spam".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let mode = Mode::MonteCarlo {
                iterations: 50,
                seed: 20260722,
            };

            let a = run(&plan, &sim_plan, &build, &scenario, mode).unwrap();
            let b = run(&plan, &sim_plan, &build, &scenario, mode).unwrap();
            assert_eq!(
                serde_json::to_string(&a).unwrap(),
                serde_json::to_string(&b).unwrap()
            );
        }

        // ------------------------------------------------------------------
        // EV-vs-MC convergence, crit-only (no procs): the same keystone
        // fixture as `keystone_matches_level_1_exactly` (dps 282.15), run
        // under `Mode::MonteCarlo` with N=10_000 at a fixed seed. Statistical
        // assertion (not exact): relative error under 2%.
        // ------------------------------------------------------------------
        #[test]
        fn monte_carlo_converges_to_ev_on_crit_only_case() {
            let plan = toy_plan();
            let build = toy_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "arena", "weight": 10,
                       "uptimes": { "enraged": 0.5 },
                       "stats": { "enemy_dr": 20.0 } } ] }"#,
            )
            .unwrap();
            let mut actions = BTreeMap::new();
            actions.insert(
                "spam".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "dps".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spam".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let ev = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            assert!(close(ev.total.dps, 282.15), "got {}", ev.total.dps);

            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &scenario,
                Mode::MonteCarlo {
                    iterations: 10_000,
                    seed: 42,
                },
            )
            .unwrap();
            let dist = mc.distribution.expect("MC mode always sets distribution");
            let rel_err = (dist.mean - ev.total.dps).abs() / ev.total.dps;
            assert!(
                rel_err < 0.02,
                "mc mean {} vs ev dps {}, relative error {rel_err}",
                dist.mean,
                ev.total.dps
            );
        }

        // ------------------------------------------------------------------
        // EV-vs-MC convergence, procs: the fractional-chance accumulator
        // fixture (chance 0.3/hit, icd 0, EV fire count 3) run under MC at
        // N=2_000, fixed seed. Loose statistical bound (15%) — MC's proc
        // count is a Binomial(10, 0.3)-per-iteration draw pooled/rounded
        // across N iterations, not expected to match the EV accumulator's
        // exact integer count, only to be IN THE NEIGHBORHOOD of it.
        // ------------------------------------------------------------------
        #[test]
        fn monte_carlo_proc_count_is_near_ev_accumulator_count() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();
            let simdef = filler_simdef(ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnHit,
                chance: "0.3".into(),
                icd: 0.0,
                apply_buff: Some("proc_buff".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            });
            let sim_plan = sim_compile(&plan, &simdef, &filler_rotation()).unwrap();

            let ev = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            let ev_count = ev.proc_counts["spark"];
            assert_eq!(ev_count, 3);

            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &scenario,
                Mode::MonteCarlo {
                    iterations: 2_000,
                    seed: 7,
                },
            )
            .unwrap();
            let mc_count = mc.proc_counts["spark"] as f64;
            let rel_err = (mc_count - ev_count as f64).abs() / ev_count as f64;
            assert!(
                rel_err < 0.15,
                "mc mean proc count {mc_count} vs ev count {ev_count}, relative error {rel_err}"
            );
        }

        // ==================================================================
        // P7b review — the two DELIBERATE behavior changes that landed with
        // the expression-valued fields. Both were previously held in place by
        // nothing (reverting either left the suite 110/110 green), which in
        // this file is exactly how a 48% EV/MC divergence got in once before.
        // ==================================================================

        // ------------------------------------------------------------------
        // (1) The slot array's time-varying tail is refreshed PER PROC inside
        // a trigger batch, not once for the batch — so a proc's `chance` sees
        // what an EARLIER proc in the same batch already did. Before the fix
        // the stat/condition PREFIX refolded on a buff application but the
        // tail did not, so a `chance` could read pre-batch sim state while a
        // CONDITION driven by the same effect already read its new value — an
        // inconsistency, not a designed snapshot.
        //
        // The discriminating effect is one that changes ONLY the tail:
        // `a_cast` free-casts `ping`, an action with no gain and no damage, so
        // nothing on that path refreshes the slots on its own (a buff
        // application would, via `apply_buff`'s own refresh, and would hide
        // the difference). All it moves is `casts.ping` — which is exactly
        // what `b_gated`'s chance reads.
        //
        // One 1s cast in a 1s fight, so there is exactly ONE trigger batch and
        // no "it fires on the next cast instead" escape hatch. Procs roll in
        // name order:
        //   with the per-proc refresh: casts.ping = 1 → b_gated fires once
        //   batch-start snapshot:      casts.ping = 0 → b_gated never fires
        // ------------------------------------------------------------------
        #[test]
        fn a_procs_effect_is_visible_to_a_later_proc_in_the_same_batch() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 1 } ] }"#).unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            // Proc-cast only (never in the rotation), and deliberately inert:
            // no gain, no damage, so nothing on the free-cast path refreshes
            // the slot tail as a side effect.
            actions.insert(
                "ping".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "y".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(1.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "a_cast".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 0.0,
                    apply_buff: None,
                    effects: Vec::new(),
                    cast_action: Some("ping".into()),
                    actions: None,
                },
            );
            procs.insert(
                "b_gated".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    // Reads sim state `a_cast` moves in this same batch.
                    chance: "casts.ping".into(),
                    icd: 0.0,
                    apply_buff: Some("y".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(
                report.actions["filler"].casts, 1,
                "exactly one trigger batch"
            );
            assert_eq!(report.proc_counts["a_cast"], 1);
            assert_eq!(report.actions["ping"].casts, 1);
            assert_eq!(
                report.proc_counts["b_gated"], 1,
                "0 = `chance` read a batch-start snapshot in which casts.ping was still 0"
            );
        }

        // ------------------------------------------------------------------
        // (2) EV mode's `on_crit` weight is the probability THIS hit crit,
        // measured with the rest of the cast BEFORE the cast's own procs run.
        // Previously the crit query was deferred to its point of use, i.e.
        // AFTER `on_cast`/`on_hit` procs had already fired — so a proc
        // triggered by a hit could retroactively raise that hit's crit
        // weight, while its DAMAGE had already been computed off the old
        // build. One hit, two `Plan` queries, two different worlds.
        //
        // Fixture: crit chance is `(crit_chance + empowered * 50) / 100` with
        // `crit_chance` = 50, so it is 0.5 while `empowered` is 0 and 1.0
        // once the buff drives it. `focus_proc` (on_hit, chance 1, icd 100)
        // applies that buff on the very first hit; `crit_proc` (on_crit,
        // chance 1) accumulates the weight. Two 1s casts complete, t=1 and 2:
        //   measured-before (correct): acc = 0.5 (t=1, empowered still 0)
        //                              acc = 0.5 + 1.0 = 1.5 at t=2 → 1 fire
        //   measured-after (old):      acc = 1.0 at t=1 → fire, acc 0
        //                              acc = 1.0 at t=2 → fire  → 2 fires
        // ------------------------------------------------------------------
        #[test]
        fn ev_on_crit_weight_is_measured_before_this_casts_own_procs() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "crit_chance"],
                     "conditions": ["empowered"],
                     "events": { "crit": { "chance": "(crit_chance + empowered * 50) / 100",
                                            "factor": "2" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 50.0 } }"#)
                    .unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 2 } ] }"#).unwrap();

            let mut actions = BTreeMap::new();
            actions.insert(
                "strike".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            let mut empowered = BTreeMap::new();
            empowered.insert("empowered".to_string(), 1.0);
            buffs.insert(
                "focus".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(100.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: empowered,
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            buffs.insert(
                "marker".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(1.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "focus_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnHit,
                    chance: "1".into(),
                    icd: 100.0, // fires on the first hit only
                    apply_buff: Some("focus".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            procs.insert(
                "crit_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCrit,
                    chance: "1".into(),
                    icd: 0.0,
                    apply_buff: Some("marker".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "strike".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["strike"].casts, 2);
            assert_eq!(report.proc_counts["focus_proc"], 1);
            assert_eq!(
                report.proc_counts["crit_proc"], 1,
                "2 = the first hit's on_crit weight was measured AFTER its own \
                 on_hit proc raised crit chance"
            );
        }
    }

    /// P7b — expression-valued sim fields and their evaluation instants.
    mod expr_fields {
        use super::*;

        // ------------------------------------------------------------------
        // BACKWARD COMPATIBILITY (the hard requirement — rtce 0.2.0 is
        // published). `simdef::P6_SPEC_SIMDEF_JSON` is the P6 design spec's
        // "Config surface" example verbatim — the SAME text `simdef.rs`'s
        // parse test uses, shared rather than copied — in which every
        // now-expression-valued position is a plain JSON NUMBER. Untagged
        // serde must keep reading them as `NumOrExpr::Num`, and the executor
        // must keep treating them exactly as the old `f64` fields.
        // ------------------------------------------------------------------

        #[test]
        fn p6_numeric_simdef_json_parses_and_compiles_to_constants() {
            let def: SimDef = serde_json::from_str(crate::simdef::P6_SPEC_SIMDEF_JSON).unwrap();
            assert_eq!(def.actions["fireball"].cooldown, NumOrExpr::Num(0.0));
            assert_eq!(def.actions["fireball"].cost["mana"], NumOrExpr::Num(40.0));
            assert_eq!(def.buffs["burning"].duration, NumOrExpr::Num(6.0));

            // …and compiles against a plan carrying the spec's names, with
            // every literal pre-baked into a `Const` (no Program at all).
            let plan_def: GameDef = serde_json::from_str(
                r#"{ "stats": ["max_mana", "mana_regen", "base_aps", "lucky_hit_chance",
                               "coeff_pct", "weapon"],
                     "conditions": ["vulnerable"],
                     "buckets": { "indep": { "fold": "product" } },
                     "pipeline": [ { "name": "hit_after_dr", "expr": "weapon * indep" },
                                   { "name": "dot_dps", "expr": "weapon * 0.1" } ],
                     "objectives": ["hit_after_dr", "dot_dps"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&plan_def).unwrap();
            let sp = sim_compile(&plan, &def, &Rotation::default()).unwrap();
            assert!(matches!(sp.actions[0].cooldown, CompiledValue::Const(v) if v == 0.0));
            assert!(matches!(sp.actions[0].cost[0].1, CompiledValue::Const(v) if v == 40.0));
            for b in &sp.buffs {
                assert!(matches!(b.duration, CompiledValue::Const(_)));
            }
        }

        // The P6c starvation pin, rebuilt from JSON with NUMERIC literals in
        // `cost` — byte-for-byte the same cadence
        // `resource_starvation_cadence_is_hand_worked` derives (casts at
        // t=0,1,5,10,15; 5 casts / 20s; 15s starved). This is the BEHAVIORAL
        // half of the compatibility contract: `NumOrExpr::Num` must reach the
        // executor as the identical number the `f64` field used to.
        #[test]
        fn p6c_starvation_pin_reproduces_from_numeric_json() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "pipeline": [ { "name": "hit", "expr": "dmg" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let simdef: SimDef = serde_json::from_str(
                r#"{ "resources": { "mana": { "max": "100", "regen_per_sec": "10" } },
                     "actions": { "spender": { "cast_time": "1", "cooldown": 0.0,
                                               "cost": { "mana": 50.0 },
                                               "damage": { "stats": {} } } },
                     "damage_objective": "hit" }"#,
            )
            .unwrap();
            let rotation: Rotation =
                serde_json::from_str(r#"{ "rules": [ { "action": "spender" } ] }"#).unwrap();
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["spender"].casts, 5);
            assert!(close(report.total.total_damage, 500.0));
            assert!(close(report.total.dps, 25.0));
            assert!(close(report.resources["mana"].time_starved, 15.0));
        }

        #[test]
        fn expr_duration_reads_the_stat_at_application() {
            let plan = flat_plan();
            let build = flat_build(); // bonus_dur = 2
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) =
                expr_duration_fixture(NumOrExpr::Expr("2 + bonus_dur".into()), 10.0);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            // Windows [1,5) and [11,15) — see the hand-worked trace above.
            assert!(
                close(report.buffs["window"].uptime, 0.4),
                "got {}",
                report.buffs["window"].uptime
            );
            // …and the literal 4.0 gives the byte-identical answer.
            let (lit_def, lit_rot) = expr_duration_fixture(NumOrExpr::Num(4.0), 10.0);
            let lit_plan = sim_compile(&plan, &lit_def, &lit_rot).unwrap();
            let lit = run(&plan, &lit_plan, &build, &scenario, Mode::Expected).unwrap();
            assert_eq!(
                report.buffs["window"].uptime, lit.buffs["window"].uptime,
                "expr `2 + bonus_dur` must behave EXACTLY as the literal 4.0"
            );
        }

        // ------------------------------------------------------------------
        // The reserved sim symbol `duration` is the SCENARIO's total length,
        // NOT the buff field of the same name (the one documented ambiguity in
        // `simdef::NumOrExpr`). A 20s fight with duration `"duration / 10"`
        // therefore gives 2s windows, not a self-reference:
        //   t=1  apply → expires t=3   |   t=11 apply → expires t=13
        // uptime = (2 + 2) / 20 = 0.2
        // ------------------------------------------------------------------
        #[test]
        fn buff_duration_expr_naming_duration_reads_the_fight_length() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) =
                expr_duration_fixture(NumOrExpr::Expr("duration / 10".into()), 10.0);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            assert!(
                close(report.buffs["window"].uptime, 0.2),
                "got {}",
                report.buffs["window"].uptime
            );
        }

        // ------------------------------------------------------------------
        // EXPR DURATION — SNAPSHOTTED at application (the semantics Task 5's
        // snapshot DoTs rest on). Same fixture, two phases:
        //   phase 1: t ∈ [0,4),  bonus_dur = 2 (from the build)
        //   phase 2: t ∈ [4,20), bonus_dur = 6 (phase stat override)
        // Hand-worked:
        //   t=1   apply — duration snapshots as 2 + 2 = 4 → expires t=5
        //   t=4   PHASE BOUNDARY raises bonus_dur to 6. The window already in
        //         flight is UNAFFECTED: it still expires at t=5, not t=9.
        //   t=5   expire. Active span [1,5) = 4s.
        //   t=11  ICD clear → apply — duration re-evaluates NOW: 2 + 6 = 8
        //         → expires t=19. Active span [11,19) = 8s.
        //   t=19  expire. (Next fire would be t=21, past duration.)
        // uptime = (4 + 8) / 20 = 12/20 = 0.6
        // A duration that re-evaluated live off the current stat would give
        // the first window 8s too → 16/20 = 0.8; one frozen at compile/start
        // time would give both windows 4s → 8/20 = 0.4. Only the snapshot
        // reading is 0.6.
        // ------------------------------------------------------------------
        #[test]
        fn expr_duration_snapshots_at_application_across_a_phase_boundary() {
            let plan = flat_plan();
            let build = flat_build(); // bonus_dur = 2
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "early", "weight": 4 },
                                 { "name": "late",  "weight": 16,
                                   "stats": { "bonus_dur": 6.0 } } ] }"#,
            )
            .unwrap();
            let (simdef, rotation) =
                expr_duration_fixture(NumOrExpr::Expr("2 + bonus_dur".into()), 10.0);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert!(
                close(report.buffs["window"].uptime, 0.6),
                "got {} (0.8 = re-evaluated live, 0.4 = frozen at start)",
                report.buffs["window"].uptime
            );
        }

        #[test]
        fn expr_cost_behaves_exactly_as_the_literal() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let (expr_def, rot) = expr_cost_fixture(NumOrExpr::Expr("20 + 10".into()));
            let expr_plan = sim_compile(&plan, &expr_def, &rot).unwrap();
            let expr_report = run(&plan, &expr_plan, &build, &scenario, Mode::Expected).unwrap();

            let (lit_def, lit_rot) = expr_cost_fixture(NumOrExpr::Num(30.0));
            let lit_plan = sim_compile(&plan, &lit_def, &lit_rot).unwrap();
            let lit_report = run(&plan, &lit_plan, &build, &scenario, Mode::Expected).unwrap();

            // The hand-worked cadence above.
            assert_eq!(expr_report.actions["spender"].casts, 9);
            assert!(
                close(expr_report.total.total_damage, 900.0),
                "got {}",
                expr_report.total.total_damage
            );
            assert!(close(expr_report.total.dps, 45.0));
            assert!(
                close(expr_report.resources["mana"].time_starved, 11.0),
                "got {}",
                expr_report.resources["mana"].time_starved
            );

            // …and identical to the literal, field for field.
            assert_eq!(
                expr_report.actions["spender"].casts,
                lit_report.actions["spender"].casts
            );
            assert_eq!(
                expr_report.total.total_damage,
                lit_report.total.total_damage
            );
            assert_eq!(
                expr_report.resources["mana"].time_starved,
                lit_report.resources["mana"].time_starved
            );
        }

        #[test]
        fn expr_cooldown_behaves_exactly_as_the_literal() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let (expr_def, rot) = expr_cooldown_fixture(NumOrExpr::Expr("5 + 5".into()));
            let expr_plan = sim_compile(&plan, &expr_def, &rot).unwrap();
            let expr_report = run(&plan, &expr_plan, &build, &scenario, Mode::Expected).unwrap();

            let (lit_def, lit_rot) = expr_cooldown_fixture(NumOrExpr::Num(10.0));
            let lit_plan = sim_compile(&plan, &lit_def, &lit_rot).unwrap();
            let lit_report = run(&plan, &lit_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(expr_report.actions["nova"].casts, 2);
            assert!(
                close(expr_report.total.total_damage, 200.0),
                "got {}",
                expr_report.total.total_damage
            );
            assert!(close(expr_report.total.dps, 10.0));
            assert_eq!(
                expr_report.actions["nova"].casts,
                lit_report.actions["nova"].casts
            );
            assert_eq!(
                expr_report.total.total_damage,
                lit_report.total.total_damage
            );
        }

        #[test]
        fn expr_gain_behaves_exactly_as_the_literal() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let (expr_def, rot) = expr_gain_fixture(NumOrExpr::Expr("50 + 50".into()));
            let expr_plan = sim_compile(&plan, &expr_def, &rot).unwrap();
            let expr_report = run(&plan, &expr_plan, &build, &scenario, Mode::Expected).unwrap();

            let (lit_def, lit_rot) = expr_gain_fixture(NumOrExpr::Num(100.0));
            let lit_plan = sim_compile(&plan, &lit_def, &lit_rot).unwrap();
            let lit_report = run(&plan, &lit_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(expr_report.actions["spender"].casts, 10);
            assert_eq!(expr_report.actions["generator"].casts, 10);
            assert!(
                close(expr_report.total.total_damage, 1000.0),
                "got {}",
                expr_report.total.total_damage
            );
            assert!(close(expr_report.total.dps, 50.0));
            assert_eq!(
                expr_report.total.total_damage,
                lit_report.total.total_damage
            );
        }

        #[test]
        fn expr_damage_stats_are_evaluated_at_cast_complete() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5 } ] }"#).unwrap();

            let mut stats = BTreeMap::new();
            stats.insert("dmg".to_string(), NumOrExpr::Expr("time * 10".into()));
            stats.insert("hits_per_use".to_string(), NumOrExpr::Expr("2".into()));
            let (simdef, rotation) = beam_fixture(stats);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.actions["beam"].casts, 5);
            assert!(
                close(report.total.total_damage, 300.0),
                "got {} (200 = evaluated at cast START)",
                report.total.total_damage
            );
            assert!(close(report.total.dps, 60.0), "got {}", report.total.dps);
        }

        // ------------------------------------------------------------------
        // FAIL-CLOSED — at the evaluation instant, never a guessed default.
        // ------------------------------------------------------------------

        #[test]
        fn negative_expr_duration_fails_closed_at_application() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) = expr_duration_fixture(NumOrExpr::Expr("0 - 5".into()), 10.0);
            // Compiling is FINE — `0 - 5` is a perfectly good expression. The
            // error belongs to the application instant (t=1, the first proc
            // fire), and must name the buff.
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap_err();
            assert!(
                e.what
                    .contains("buff `window` duration at application (t=1)"),
                "got: {}",
                e.what
            );
            assert!(e.what.contains("-5"), "got: {}", e.what);
        }

        #[test]
        fn non_finite_expr_duration_fails_closed_at_application() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) = expr_duration_fixture(NumOrExpr::Expr("1 / 0".into()), 10.0);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap_err();
            assert!(
                e.what
                    .contains("buff `window` duration at application (t=1)"),
                "got: {}",
                e.what
            );
            assert!(e.what.contains("inf"), "got: {}", e.what);
        }

        #[test]
        fn expr_cost_referencing_an_unknown_symbol_is_a_compile_error() {
            let plan = flat_plan();
            let (simdef, rotation) = expr_cost_fixture(NumOrExpr::Expr("mystery_stat + 1".into()));
            let e = sim_compile(&plan, &simdef, &rotation).unwrap_err();
            assert!(e.what.contains("mystery_stat"), "got: {}", e.what);
            assert!(e.what.contains("spender"), "got: {}", e.what);
            // Positioned, like every other expression error in this engine.
            assert!(e.what.contains("at byte"), "got: {}", e.what);
        }

        #[test]
        fn expr_duration_referencing_a_pipeline_stage_is_a_compile_error() {
            // Stages/buckets stay invisible to the sim symbol space — an
            // expression-valued field is no exception.
            let plan = flat_plan();
            let (simdef, rotation) =
                expr_duration_fixture(NumOrExpr::Expr("hidden_stage".into()), 10.0);
            let e = sim_compile(&plan, &simdef, &rotation).unwrap_err();
            assert!(e.what.contains("hidden_stage"), "got: {}", e.what);
            assert!(e.what.contains("window"), "got: {}", e.what);
        }

        #[test]
        fn negative_expr_cooldown_fails_closed_at_cast_start() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) = expr_cooldown_fixture(NumOrExpr::Expr("0 - 1".into()));
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap_err();
            assert!(
                e.what.contains("action `nova` cooldown at cast start"),
                "got: {}",
                e.what
            );
            assert!(
                e.what.contains("must be finite and >= 0"),
                "got: {}",
                e.what
            );
        }

        #[test]
        fn negative_expr_cost_fails_closed_at_the_decision_instant() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) = expr_cost_fixture(NumOrExpr::Expr("0 - 5".into()));
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap_err();
            assert!(
                e.what
                    .contains("action `spender` cost `mana` at a rotation decision"),
                "got: {}",
                e.what
            );
            assert!(
                e.what.contains("must be finite and >= 0"),
                "got: {}",
                e.what
            );
        }

        #[test]
        fn negative_expr_gain_fails_closed_at_cast_complete() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) = expr_gain_fixture(NumOrExpr::Expr("0 - 5".into()));
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap_err();
            assert!(
                e.what
                    .contains("action `generator` gain `mana` at cast complete"),
                "got: {}",
                e.what
            );
            assert!(
                e.what.contains("must be finite and >= 0"),
                "got: {}",
                e.what
            );
        }

        #[test]
        fn non_finite_expr_damage_stat_fails_closed_at_cast_complete() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5 } ] }"#).unwrap();

            let mut stats = BTreeMap::new();
            // 0/0 = NaN — a stat may legitimately be NEGATIVE, so finiteness
            // is the only check here (see `simdef::NumOrExpr`).
            stats.insert("dmg".to_string(), NumOrExpr::Expr("0 / 0".into()));
            let (simdef, rotation) = beam_fixture(stats);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap_err();
            assert!(
                e.what
                    .contains("action `beam` damage.stats `dmg` at cast complete"),
                "got: {}",
                e.what
            );
            assert!(e.what.contains("NaN"), "got: {}", e.what);
        }

        // A NEGATIVE damage stat is legal (only finiteness is enforced) —
        // `dmg` = -100 over a 5s fight yields 5 casts × -100 = -500. Pinned so
        // the finite-only rule can't silently tighten into a >= 0 check.
        #[test]
        fn negative_expr_damage_stat_is_allowed() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5 } ] }"#).unwrap();

            let mut stats = BTreeMap::new();
            stats.insert("dmg".to_string(), NumOrExpr::Expr("0 - 100".into()));
            let (simdef, rotation) = beam_fixture(stats);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            assert_eq!(report.actions["beam"].casts, 5);
            assert!(
                close(report.total.total_damage, -500.0),
                "got {}",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // (3) `BuffDef::duration` reads the LIVE state at the application
        // instant — which differs between the two application paths, and
        // deliberately so (see `Sim::apply_buff`'s doc comment; Task 4's
        // reapply policies build on this).
        //   first application (buff down): `buff.window` reads 0
        //   refresh        (buff up):      `buff.window` reads 1
        // duration `"5 - buff.window * 4"` therefore opens a 5s window and
        // every refresh CUTS it to 1s. With `icd` 2 the proc fires on alternate
        // filler completions, so hand-worked:
        //   t=1  apply  (down → 5) → expires t=6 ; icd clear at 3
        //   t=3  refresh (up  → 1) → expires t=4
        //   t=4  expire.  window [1,4)  = 3s      ; icd clear at 5
        //   t=5  apply  (down → 5) → expires t=10
        //   t=7  refresh (up  → 1) → expires t=8
        //   t=8  expire.  window [5,8)  = 3s
        //   …repeating every 4s: [9,12), [13,16), [17,20)
        // uptime = 5 × 3 / 20 = 15/20 = 0.75
        // If BOTH paths read `buff.window` as 0 the duration is always 5, every
        // refresh extends, and the buff never lapses → 19/20 = 0.95.
        // ------------------------------------------------------------------
        #[test]
        fn expr_duration_reads_the_live_state_on_both_application_paths() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();
            let (simdef, rotation) =
                expr_duration_fixture(NumOrExpr::Expr("5 - buff.window * 4".into()), 2.0);
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert!(
                close(report.buffs["window"].uptime, 0.75),
                "got {} (0.95 = the refresh path read `buff.window` as 0)",
                report.buffs["window"].uptime
            );
        }

        // ------------------------------------------------------------------
        // (4) A resource's `max`/`regen_per_sec` is re-derived on every
        // effective-state change, against the slot array AS OF that change —
        // tail included, uniformly at every call site. `refresh_effective_state`
        // owns that refresh so the freshness never depends on which caller
        // last happened to update the tail (a stale read there is silent).
        //
        // Fixture: `mana` has `max` = `"50 + buff.boost * 50"`, regen 10/s, no
        // costs. Hand-worked over a 20s fight:
        //   t=0   initial fold, boost down → max 50, pool starts full at 50
        //   t=1   filler completes, proc applies `boost` → refold → max 100
        //         (pool stays 50 and starts refilling at 10/s)
        //   t=6   pool reaches the new cap of 100 and pins there
        //   time_capped = [0,1) + [6,20) = 1 + 14 = 15s (the t=1 refold
        //   settles the full pool first — 1s capped at max 50 — then the
        //   pool refills from 50 to the new cap of 100 in 5s). A cap
        //   increase from a full pool gives 15 whether or not the refold
        //   settles; `resource_refold_settles_at_the_old_rate_first` is the
        //   pin that tells the two apart.
        // If the refold read a stale tail (boost still down) the cap stays 50,
        // the pool is at cap the whole fight, and time_capped = 20.
        // ------------------------------------------------------------------
        #[test]
        fn resource_max_expr_refolds_against_the_applying_buff() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let mut resources = BTreeMap::new();
            resources.insert(
                "mana".to_string(),
                ResourceDef {
                    initial: None,
                    extra: Default::default(),
                    max: "50 + buff.boost * 50".into(),
                    regen_per_sec: "10".into(),
                },
            );
            let mut actions = BTreeMap::new();
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "boost".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(100.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "boost_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 100.0,
                    apply_buff: Some("boost".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources,
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.proc_counts["boost_proc"], 1);
            assert!(
                close(report.resources["mana"].time_capped, 15.0),
                "got {} (20 = the refold read a stale tail and kept max at 50)",
                report.resources["mana"].time_capped
            );
        }

        // ------------------------------------------------------------------
        // A refold SETTLES every resource at the old max/regen before it
        // re-derives them: the new rate applies from the change onward, never
        // to the span before it.
        //
        // Fixture: `mana` max 100, regen `"buff.boost * 10"` (0 until `boost`
        // lands, 10/s after). `spend` (cast 1s, cost 50, cooldown 100) is cast
        // once, at t=0; its on_cast proc applies `boost` at t=1. Hand-worked
        // over 20s:
        //   t=0   cost settles the full pool: 100 → 50, regen 0
        //   t=1   boost refold: the pool is still 50 (regen was 0 on [0,1));
        //         from here it refills at 10/s
        //   t=6   pool reaches 100 and pins → time_capped = 20 − 6 = 14
        // An unsettled refold applies 10/s from t=0 instead: the pool reaches
        // 100 at t=5 and time_capped = 15.
        // ------------------------------------------------------------------
        #[test]
        fn resource_refold_settles_at_the_old_rate_first() {
            let plan = flat_plan();
            let build = flat_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 20 } ] }"#).unwrap();

            let mut resources = BTreeMap::new();
            resources.insert(
                "mana".to_string(),
                ResourceDef {
                    initial: None,
                    extra: Default::default(),
                    max: "100".into(),
                    regen_per_sec: "buff.boost * 10".into(),
                },
            );
            let mut actions = BTreeMap::new();
            actions.insert(
                "spend".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(100.0),
                    cost: BTreeMap::from([("mana".to_string(), NumOrExpr::Num(50.0))]),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "boost".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(100.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "boost_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 0.0,
                    apply_buff: Some("boost".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources,
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "spend".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_eq!(report.proc_counts["boost_proc"], 1);
            assert!(
                close(report.resources["mana"].time_capped, 14.0),
                "got {} (15 = the refold applied the new regen to [0,1) too)",
                report.resources["mana"].time_capped
            );
        }

        // ------------------------------------------------------------------
        // Symbol-space invisibility holds at ALL FIVE expression-valued sites,
        // not just `duration`: pipeline stages and buckets are absent from the
        // sim symbol space by design, so naming one is the same fail-closed,
        // positioned "unknown identifier" any other unresolved name gets. All
        // five route through the one `compile_value` helper, which is exactly
        // why this is table-driven rather than five hand-written tests.
        // ------------------------------------------------------------------
        #[test]
        fn every_expression_valued_field_rejects_a_pipeline_stage() {
            let plan = flat_plan();
            let stage = || NumOrExpr::Expr("hidden_stage".into());
            let mut damage_stats = BTreeMap::new();
            damage_stats.insert("dmg".to_string(), stage());

            let cases: Vec<(&str, (SimDef, Rotation))> = vec![
                ("duration", expr_duration_fixture(stage(), 10.0)),
                ("cooldown", expr_cooldown_fixture(stage())),
                ("cost", expr_cost_fixture(stage())),
                ("gain", expr_gain_fixture(stage())),
                ("damage.stats", beam_fixture(damage_stats)),
            ];
            for (field, (simdef, rotation)) in cases {
                let e = match sim_compile(&plan, &simdef, &rotation) {
                    Err(e) => e,
                    Ok(_) => panic!("`{field}` accepted a pipeline stage"),
                };
                assert!(
                    e.what.contains("hidden_stage"),
                    "`{field}` error should name the stage, got: {}",
                    e.what
                );
                assert!(
                    e.what.contains(field),
                    "`{field}` error should name the field, got: {}",
                    e.what
                );
                assert!(
                    e.what.contains("at byte"),
                    "`{field}` error should be positioned, got: {}",
                    e.what
                );
            }
        }
    }

    /// P7c — the buff instance runtime: stacks and reapply policies.
    mod stacks {
        use super::*;

        // ------------------------------------------------------------------
        // `add_refresh_all` (PoE2 charges): count +1 up to `max_stacks`, and
        // EVERY instance's expiry reset to `now + duration` — one shared
        // clock. duration 5, max_stacks 3, applications t=0,2,4,…,18.
        //
        //   t=0   push          → 1 instance,  all expire 5
        //   t=2   push          → 2 instances, all expire 7
        //   t=4   push          → 3 instances, all expire 9
        //   t=6+  AT CAP: no new instance, but the shared clock still resets
        //         (all expire 11, 13, …, 23) — so the stack never falls off
        //         inside the 20s sim.
        // Stack trajectory: 1 on [0,2), 2 on [2,4), 3 on [4,20].
        //   avg_stacks = (1·2 + 2·2 + 3·16) / 20 = (2 + 4 + 48) / 20 = 2.7
        //   buff_uptime = 20/20 = 1.0
        //
        // Per-hit (`boost` is a PRODUCT bucket, one +10 contribution scaled by
        // the stack count): 1 stack → 100 × (1 + 10/100) = 110; 3 stacks →
        // 100 × (1 + 30/100) = 130 (NOT 100 × 1.1³ = 133.1 — the count scales
        // the contribution's VALUE, it does not repeat the contribution).
        //
        // Which hit sees which count: a cast's damage is measured BEFORE that
        // cast's own procs roll, so the hit AT an application instant still
        // reads the pre-application count.
        //   t=1: 1 stack → 110      t=2: 1 stack → 110
        //   t=3: 2 stacks → 120     t=4: 2 stacks → 120
        //   t=5..20 (16 hits): 3 stacks → 130
        //   total = 110 + 110 + 120 + 120 + 16×130 = 460 + 2080 = 2540
        // ------------------------------------------------------------------
        #[test]
        fn add_refresh_all_stacks_to_the_cap_on_one_shared_clock() {
            let plan = stack_plan();
            let build = stack_build();
            let simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "1", 2.0);
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert_eq!(report.actions["filler"].casts, 20);
            assert!(
                close(report.buffs["charge"].avg_stacks, 2.7),
                "avg_stacks: got {} — want (1·2 + 2·2 + 3·16)/20 = 2.7",
                report.buffs["charge"].avg_stacks
            );
            assert!(
                close(report.buffs["charge"].uptime, 1.0),
                "buff_uptime: got {} — the shared clock resets every 2s against \
                 a 5s duration, so `charge` never falls off",
                report.buffs["charge"].uptime
            );
            assert!(
                close(report.total.total_damage, 2540.0),
                "total damage: got {} — want 110+110+120+120+16×130 = 2540 \
                 (per-hit 110 at 1 stack, 130 at 3 — NOT 133.1)",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // The shared clock's other half: when applications STOP, all three
        // instances fall off TOGETHER at (last application + duration).
        //
        // Same fixture, except applications stop after t=4. Stopping them is
        // what needs a workaround today: the `charge_pulse` proc is `on_cast`
        // and any action's cast triggers it, so lengthening `charge_gen`'s
        // cooldown alone would NOT stop the filler from carrying the same
        // cadence. A `chance` of `"time <= 4"` gates the proc off instead —
        // 1 while the clock is ≤ 4, 0 after, so the EV accumulator stops
        // banking anything at all.
        // The icd==cooldown coincidence here is deliberate and STAYS after
        // P7d. This fixture is about STACKS, not about how a buff gets
        // applied; it reaches for a proc because until P7d that was the only
        // mechanism, and `ActionDef::apply_buff` cannot express its varying
        // `chance` in any case. Keeping it also keeps the PROC application
        // path covered — `mod action_scoped` pins the action path separately.
        //
        //   t=0 push → 1 instance,  all expire 5
        //   t=2 push → 2 instances, all expire 7
        //   t=4 push → 3 instances, all expire 9
        //   t=6 chance 0 → no application ever again
        //   t=9 ALL THREE expire at once → 0 stacks
        // Stack trajectory: 1 on [0,2), 2 on [2,4), 3 on [4,9), 0 on [9,20].
        //   avg_stacks  = (1·2 + 2·2 + 3·5) / 20 = (2 + 4 + 15) / 20 = 1.05
        //   buff_uptime = 9 / 20 = 0.45
        //
        // If instances kept their OWN clocks instead (i.e. `add_independent`
        // semantics leaking in) they would expire at 5, 7 and 9 — 3 stacks
        // only on [4,5) — and avg_stacks would read (1·2+2·2+3·1+2·2+1·2)/20
        // = 0.75 against the same 0.45 uptime.
        // ------------------------------------------------------------------
        #[test]
        fn add_refresh_all_expires_every_instance_together() {
            let plan = stack_plan();
            let build = stack_build();
            let simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "time <= 4", 2.0);
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert!(
                close(report.buffs["charge"].uptime, 0.45),
                "buff_uptime: got {} — all three instances share one clock and \
                 expire together at 4+5=9, so 9/20 = 0.45",
                report.buffs["charge"].uptime
            );
            assert!(
                close(report.buffs["charge"].avg_stacks, 1.05),
                "avg_stacks: got {} — want (1·2 + 2·2 + 3·5)/20 = 1.05",
                report.buffs["charge"].avg_stacks
            );
        }

        // ------------------------------------------------------------------
        // The span still OPEN when the sim ends counts: `finalize` closes the
        // stack integral at `duration` exactly the way it closes
        // `buff_uptime`'s active span.
        //
        // The same `add_refresh_all` fixture over 25s instead of 20s. The
        // last application lands at t=24 (applications are every 2s and the
        // proc's icd then runs to 26, so the t=25 hit is gated) — so the
        // final second is absorbed by nothing but `finalize`.
        //   ∫ stacks dt = 1·2 + 2·2 + 3·21 = 2 + 4 + 63 = 69
        //   avg_stacks  = 69 / 25 = 2.76
        // Dropping `finalize`'s flush would silently report 66/25 = 2.64.
        // ------------------------------------------------------------------
        #[test]
        fn avg_stacks_integrates_the_span_still_open_when_the_sim_ends() {
            let plan = stack_plan();
            let build = stack_build();
            let simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "1", 2.0);
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 25 } ] }"#).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert!(
                close(report.buffs["charge"].avg_stacks, 2.76),
                "avg_stacks: got {} — want (1·2 + 2·2 + 3·21)/25 = 2.76 (2.64 \
                 would mean the final open span went uncounted)",
                report.buffs["charge"].avg_stacks
            );
        }

        // ------------------------------------------------------------------
        // `add_independent` (PoE2 poison): every instance keeps its OWN
        // duration, and at `max_stacks` the EARLIEST-EXPIRING instance is
        // evicted to make room for the new one.
        //
        // max_stacks 2, duration 4, applications at t=0,1,2 (icd 1, and the
        // same `"time <= 2"` gate as above stops them after t=2; `charge_gen`
        // is parked on a 100s cooldown so it contributes only the t=0
        // application and the filler carries t=1 and t=2).
        // This fixture applies its buff from a PROC, and stays that way after
        // P7d — note there is no icd==cooldown coincidence here at all (see
        // the parameters below). It is about STACKS/DoTs, not about how a buff
        // gets applied; it reaches for a proc because until P7d that was the
        // only mechanism, and `ActionDef::apply_buff` cannot express its
        // `chance` gate in any case. Keeping it also keeps the PROC
        // application path covered — `mod action_scoped` pins the action path
        // separately.
        //
        //   t=0 push       → [exp 4]           len 1
        //   t=1 push       → [exp 4, exp 5]    len 2
        //   t=2 AT CAP: evict the earliest-expiring (exp 4), push exp 6
        //                  → [exp 5, exp 6]    len 2
        //   t=5 exp-5 instance expires → [exp 6]  len 1
        //   t=6 exp-6 instance expires → []       len 0
        // Stack trajectory: 1 on [0,1), 2 on [1,5), 1 on [5,6), 0 on [6,20].
        //   avg_stacks  = (1·1 + 2·4 + 1·1) / 20 = (1 + 8 + 1) / 20 = 0.5
        //   buff_uptime = 6 / 20 = 0.3
        //
        // Evicting the NEWEST instead would leave [exp 4, exp 6]: same 0.3
        // uptime, but avg_stacks (1·1 + 2·3 + 1·2)/20 = 0.45. Not evicting at
        // all (cap ignored) would leave [4,5,6]: uptime 0.3, avg_stacks
        // (1·1 + 2·1 + 3·2 + 2·1 + 1·1)/20 = 0.6. So `avg_stacks` is the
        // assertion that actually pins the eviction rule.
        // ------------------------------------------------------------------
        #[test]
        fn add_independent_evicts_the_earliest_expiring_at_the_cap() {
            let plan = stack_plan();
            let build = stack_build();
            let simdef = stack_simdef(
                ReapplyPolicy::AddIndependent,
                2,
                4.0,
                100.0,
                "time <= 2",
                1.0,
            );
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert!(
                close(report.buffs["charge"].avg_stacks, 0.5),
                "avg_stacks: got {} — want (1·1 + 2·4 + 1·1)/20 = 0.5 (0.45 \
                 would mean the NEWEST instance was evicted; 0.6 would mean the \
                 cap was ignored)",
                report.buffs["charge"].avg_stacks
            );
            assert!(
                close(report.buffs["charge"].uptime, 0.3),
                "buff_uptime: got {} — the last instance expires at 2+4=6, so 6/20 = 0.3",
                report.buffs["charge"].uptime
            );
        }

        // ------------------------------------------------------------------
        // `stacks.<buff>` in a rotation `when`: a rule gated on
        // `stacks.charge >= 3` cannot fire before the third instance lands.
        //
        // Same `add_refresh_all` fixture as the 2.7 pin (stacks reach 3 at
        // t=4), plus a `nuke` action: instant, 1000s cooldown so it casts
        // EXACTLY ONCE, and a `damage.stats` override of `dmg` to the
        // expression `time` — so `actions["nuke"].damage` reads back the
        // instant it cast, multiplied by the boost live at that instant.
        //
        // At t=4 the filler's completion applies the third instance, and only
        // THEN does the decision loop run: `charge_gen` (first rule, off
        // cooldown at 4) casts, then `nuke`'s `when` sees stacks = 3 and
        // fires. Its damage is `time × (1 + 30/100)` = 4 × 1.3 = 5.2.
        // A rule that ignored the gate would fire at t=0 (damage 0 × 1.0 =
        // 0); one that mis-read `stacks` as `buff` (1 while active) likewise.
        // ------------------------------------------------------------------
        #[test]
        fn stacks_symbol_gates_a_rotation_rule_until_the_third_instance() {
            let plan = stack_plan();
            let build = stack_build();
            let mut simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "1", 2.0);
            let mut nuke_stats = BTreeMap::new();
            nuke_stats.insert("dmg".to_string(), NumOrExpr::Expr("time".into()));
            simdef.actions.insert(
                "nuke".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(1000.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: nuke_stats,
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "charge_gen".into(),
                        when: None,
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "nuke".into(),
                        when: Some("stacks.charge >= 3".into()),
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "filler".into(),
                        when: None,
                    },
                ],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert_eq!(report.actions["nuke"].casts, 1, "1000s cooldown, 20s sim");
            assert!(
                close(report.actions["nuke"].damage, 5.2),
                "nuke damage: got {} — `dmg` is the expression `time`, so this \
                 reads back t × boost = 4 × 1.3 = 5.2 (a t=0 cast would read 0)",
                report.actions["nuke"].damage
            );
        }

        // ------------------------------------------------------------------
        // A stacked DoT ticks at rate × STACK COUNT: k instances of the same
        // non-snapshot `tick_objective` tick k times over.
        //
        // Same `add_refresh_all` fixture as the 2.7 pin, with `charge` also
        // ticking the toy plan's `dot` objective (`dmg × 0.5` = 50/s at one
        // stack — deliberately independent of `boost`, so the rate is a clean
        // constant per stack).
        //
        //   DoT damage = 50 × ∫ stacks dt = 50 × (avg_stacks × duration)
        //              = 50 × (2.7 × 20) = 50 × 54 = 2700
        //   hits are unchanged at 2540, so total = 2540 + 2700 = 5240.
        // A rate that ignored the stack count would tick a flat 50/s for the
        // 20 active seconds = 1000, for a total of 3540.
        // ------------------------------------------------------------------
        #[test]
        fn a_stacked_dot_ticks_at_rate_times_stack_count() {
            let plan = stack_plan();
            let build = stack_build();
            let mut simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "1", 2.0);
            simdef.buffs.get_mut("charge").unwrap().tick_objective =
                Some(TickObjective::live("dot"));
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            let hits: f64 = report.actions["filler"].damage;
            assert!(close(hits, 2540.0), "hit damage moved: {hits}");
            assert!(
                close(report.total.total_damage - hits, 2700.0),
                "DoT damage: got {} — want 50/s × 54 stack-seconds = 2700 \
                 (1000 would mean the rate ignored the stack count)",
                report.total.total_damage - hits
            );
        }

        // ------------------------------------------------------------------
        // `buff.X` and `buff_remaining.X` under MULTIPLE live instances — the
        // two symbols whose meaning only becomes observable once a buff can
        // stack, and which every other fixture in this file leaves ambiguous
        // by having exactly one instance.
        //
        // `add_independent`, cap 3 (never reached), duration 4, applications
        // at t=0 and t=1 only (icd 1 with a `"time <= 1"` chance gate;
        // `charge_gen` parked on a 100s cooldown supplies t=0 and the filler
        // supplies t=1):
        //   instance A applied t=0 → expires 4
        //   instance B applied t=1 → expires 5
        //
        // Two instant probe actions, each cast exactly once (1000s cooldown)
        // and gated `when: "time >= 2"`, read a symbol back as DAMAGE by
        // overriding `dmg` with it — at t=2, with 2 stacks live, `boost` is
        // 1 + 20/100 = 1.2:
        //   `probe_remaining`  dmg = buff_remaining.charge
        //       LONGEST: max(4−2, 5−2) = 3 → 3 × 1.2 = 3.6
        //       (soonest would be min(2, 3) = 2 → 2.4)
        //   `probe_flag`       dmg = buff.charge
        //       FLAG: 1 (any instance live) → 1 × 1.2 = 1.2
        //       (a count would be 2 → 2.4; `stacks.charge` is the counted one)
        // ------------------------------------------------------------------
        #[test]
        fn buff_flag_is_binary_and_buff_remaining_is_the_longest_window() {
            let plan = stack_plan();
            let build = stack_build();
            let mut simdef = stack_simdef(
                ReapplyPolicy::AddIndependent,
                3,
                4.0,
                100.0,
                "time <= 1",
                1.0,
            );
            for (name, expr) in [
                ("probe_remaining", "buff_remaining.charge"),
                ("probe_flag", "buff.charge"),
            ] {
                let mut stats = BTreeMap::new();
                stats.insert("dmg".to_string(), NumOrExpr::Expr(expr.into()));
                simdef.actions.insert(
                    name.to_string(),
                    ActionDef {
                        gcd: None,
                        crit_rolls: None,
                        travel: None,
                        free_cast_procs: false,
                        extra: Default::default(),
                        measure: None,
                        cast_time: Some("0".into()),
                        segments: Vec::new(),
                        cooldown: NumOrExpr::Num(1000.0),
                        cost: BTreeMap::new(),
                        gain: BTreeMap::new(),
                        damage: Some(ActionDamage {
                            extra: Default::default(),
                            stats,
                        }),
                        apply_buff: Vec::new(),
                        effects: Vec::new(),
                    },
                );
            }
            let probe = |action: &str| Rule {
                interrupt: None,
                interrupt_if: None,
                interrupt_immediate: false,
                while_casting: false,
                extra: Default::default(),
                action: action.into(),
                when: Some("time >= 2".into()),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "charge_gen".into(),
                        when: None,
                    },
                    probe("probe_remaining"),
                    probe("probe_flag"),
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "filler".into(),
                        when: None,
                    },
                ],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert_eq!(report.actions["probe_remaining"].casts, 1);
            assert!(
                close(report.actions["probe_remaining"].damage, 3.6),
                "buff_remaining.charge read back as {} — want the LONGEST live \
                 window, max(2, 3) = 3, × boost 1.2 = 3.6 (2.4 would mean the \
                 SOONEST expiry)",
                report.actions["probe_remaining"].damage
            );
            assert_eq!(report.actions["probe_flag"].casts, 1);
            assert!(
                close(report.actions["probe_flag"].damage, 1.2),
                "buff.charge read back as {} — want the binary flag 1 × boost \
                 1.2 = 1.2 (2.4 would mean it had drifted into a stack COUNT)",
                report.actions["probe_flag"].damage
            );
        }

        // ------------------------------------------------------------------
        // Conditions are driven at their FULL configured value while ANY
        // instance is live, and are NEVER scaled by the stack count — the
        // spec's most emphatic "deliberately not", and the one thing a
        // stacking buff's `conditions` map could plausibly be read to mean.
        // A condition is an uptime FRACTION, not a quantity: "3 stacks of
        // 70%-uptime" has no meaning.
        //
        // The `add_refresh_all` fixture from the 2.7 pin, with `charge` also
        // driving `focused = 1.0`. `charge` is live for the whole 20s (the
        // shared clock resets every 2s against a 5s duration), so the
        // computed blend is a flat
        //   condition_uptime[focused] = 1.0 × 20 / 20 = 1.0
        // A stack-scaled condition would instead integrate 1, 2 and 3 over
        // the very trajectory `avg_stacks` measures and report 2.7.
        //
        // NB this is observable on the REPORTING surface, not through damage:
        // `Plan` clamps every condition uptime into [0, 1] before folding, so
        // a scaled 3.0 would fold identically to 1.0 and leave the dps pins
        // silent. That clamp is why the assertion below is the one that has
        // to exist.
        // ------------------------------------------------------------------
        #[test]
        fn a_stacking_buffs_condition_is_not_scaled_by_the_stack_count() {
            let plan = stack_plan();
            let build = stack_build();
            let mut simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "1", 2.0);
            simdef
                .buffs
                .get_mut("charge")
                .unwrap()
                .conditions
                .insert("focused".to_string(), 1.0);
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            // The trajectory a scaled condition would follow, pinned here so
            // the contrast is explicit rather than implied.
            assert!(close(report.buffs["charge"].avg_stacks, 2.7));
            assert!(
                close(report.condition_uptime["focused"], 1.0),
                "condition_uptime[focused]: got {} — a buff drives its \
                 condition at its configured 1.0 for as long as ANY instance \
                 is live; 2.7 would mean the stack count had scaled it",
                report.condition_uptime["focused"]
            );
        }

        // ------------------------------------------------------------------
        // EV/MC agreement gate (P7 spec): the stack trajectory must be the
        // SAME in both modes. With `chance: "1"` every application is
        // certain, so this is exact rather than statistical — MC's per-roll
        // `rng.next_f64() < 1.0` is always true (`next_f64` is in [0,1)), and
        // the plan has no events for `evaluate_phase_sampled` to branch on.
        // Both modes must therefore land on the same 2.7.
        // ------------------------------------------------------------------
        #[test]
        fn stack_trajectory_agrees_between_ev_and_monte_carlo() {
            let plan = stack_plan();
            let build = stack_build();
            let simdef = stack_simdef(ReapplyPolicy::AddRefreshAll, 3, 5.0, 2.0, "1", 2.0);
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();
            let scenario = twenty_second_dummy();

            let ev = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &scenario,
                Mode::MonteCarlo {
                    iterations: 8,
                    seed: 7,
                },
            )
            .unwrap();

            assert!(
                close(ev.buffs["charge"].avg_stacks, 2.7)
                    && close(mc.buffs["charge"].avg_stacks, 2.7),
                "EV {} vs MC {} — both must be 2.7",
                ev.buffs["charge"].avg_stacks,
                mc.buffs["charge"].avg_stacks
            );
            assert!(
                close(ev.total.total_damage, mc.total.total_damage),
                "EV {} vs MC {} total damage",
                ev.total.total_damage,
                mc.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // The EV/MC gate again, this time in the STOCHASTIC regime the spec
        // actually names — a steady-state stack COUNT, not a deterministic
        // trajectory. `add_independent`, UNBOUNDED (max_stacks 0), duration
        // 4, applied by an `on_hit` proc at chance 0.5 with no ICD against
        // the filler's 1 hit/s cadence.
        //
        // Steady state, both modes: applications arrive at 0.5/s and each
        // instance lives 4s, so by Little's law the mean live count is
        //   L = λ × W = 0.5 × 4 = 2.
        //
        // EV, exactly (the accumulator crosses on every second hit, so
        // applications land at t=2,4,…,40 and an instance applied at t is
        // live on [t, t+4)):
        //   [0,2)  0 stacks   [2,4)  1 stack    [4,6)  2 stacks
        //   [6,40] 2 stacks — at every t≥6 exactly the two applications in
        //          (t−4, t] are live (at t=6 the t=2 instance expires BEFORE
        //          the t=6 hit applies its own: same instant, lower seq).
        //   ∫ stacks dt = 1·2 + 2·2 + 2·34 = 2 + 4 + 68 = 74
        //   avg_stacks  = 74 / 40 = 1.85
        //
        // MC rolls each hit exactly, so it reaches the same steady-state 2
        // but ramps in faster — its first application can land at t=1, where
        // EV's accumulator defers to t=2. Its expected integral is
        //   0 + 0.5 + 1.0 + 1.5 + 2.0×36 = 75 → 1.875,
        // i.e. 1.4% above EV's 1.85 from the RAMP alone, with the
        // steady-state level identical. Hence: EV pinned exactly, and the two
        // required within 5% of each other. If they ever diverge the way the
        // P6 review's ICD-bound proc regime did (+48%), this is the test that
        // says so.
        // ------------------------------------------------------------------
        #[test]
        fn steady_state_stack_count_converges_between_ev_and_monte_carlo() {
            let plan = stack_plan();
            let build = stack_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 40 } ] }"#).unwrap();
            // Unbounded `add_independent`, applied by an on_hit proc at 0.5.
            let mut simdef = stack_simdef(ReapplyPolicy::AddIndependent, 0, 4.0, 100.0, "0.5", 0.0);
            simdef.procs.get_mut("charge_pulse").unwrap().trigger = Trigger::OnHit;
            let sim_plan = sim_compile(&plan, &simdef, &stack_rotation()).unwrap();

            let ev = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &scenario,
                Mode::MonteCarlo {
                    iterations: 2_000,
                    seed: 7,
                },
            )
            .unwrap();

            let (a, b) = (ev.buffs["charge"].avg_stacks, mc.buffs["charge"].avg_stacks);
            assert!(
                close(a, 1.85),
                "EV avg_stacks {a} — want the hand-worked 74/40 = 1.85 \
                 (steady-state 2 with the accumulator's t=0..2 ramp)"
            );
            let rel_err = (b - a).abs() / a;
            assert!(
                rel_err < 0.05,
                "EV avg_stacks {a} vs MC {b}, relative error {rel_err} — the \
                 modes must agree on the steady-state stack count"
            );
        }

        // ------------------------------------------------------------------
        // Degenerate guard, stated as a test rather than left implicit: a
        // 0.2.0 binary buff (`max_stacks: 1`, `on_reapply: refresh` — the
        // serde defaults) is exactly a one-instance buff, so its `avg_stacks`
        // and its `buff_uptime` are the SAME number. Reuses the P6d proc
        // fixture whose 0.05 uptime is already hand-worked above.
        // ------------------------------------------------------------------
        #[test]
        fn a_binary_buffs_avg_stacks_equals_its_uptime() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();
            let simdef = filler_simdef(ProcDef {
                extra: Default::default(),
                rolls: None,
                seen: None,
                trigger: Trigger::OnHit,
                chance: "0.3".into(),
                icd: 4.0,
                apply_buff: Some("proc_buff".into()),
                effects: Vec::new(),
                cast_action: None,
                actions: None,
            });
            let sim_plan = sim_compile(&plan, &simdef, &filler_rotation()).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert!(
                close(report.buffs["proc_buff"].avg_stacks, 0.05),
                "got {} — one instance at a time, so this must equal the \
                 hand-worked 0.05 uptime",
                report.buffs["proc_buff"].avg_stacks
            );
            assert!(close(
                report.buffs["proc_buff"].avg_stacks,
                report.buffs["proc_buff"].uptime
            ));
        }
    }

    /// P7c-T2 — snapshot DoTs, `strongest`, and EV/MC agreement on
    /// instance TOTALS (the stack-count agreement lives in `stacks`).
    mod snapshot {
        use super::*;

        // ══════════════════════════════════════════════════════════════════
        // The shared snapshot fixture, hand-traced once here.
        //
        //   plan    `hit = dmg × boost`, `dot = dmg × 0.5 × boost × dot_scale`
        //           — TWO independent handles on the DoT rate, because the
        //           fixtures below need to move it two different ways.
        //           `boost` is a PRODUCT bucket, so a `+100` CONTRIBUTION
        //           doubles it (what a buff can do mid-fight); `dot_scale` is
        //           a stat a PHASE can override, and it appears in the `dot`
        //           stage ONLY. That last part is deliberate: a phase `stats`
        //           override wins over an action's `damage.stats` overlay, so
        //           overriding a stat the HIT reads would un-zero the
        //           filler's damage (it did, in the first draft of this
        //           fixture — 1200 of hit damage where the fixture promises
        //           0).
        //   build   `dmg = 100`, `dot_scale = 1` → the dot objective is 50/s
        //           at boost 1. R = 50 is the per-instance snapshot rate
        //           every pin below is quoted in.
        //   opener  cast_time 0, cooldown 1000 — one instant cast at t=0,
        //           whose only job is to put an application AT t=0.
        //   filler  cast_time 1, `damage.stats { dmg: 0 }` — one cast per
        //           second completing at t=1,2,…, and its hit damage is ZERO
        //           by construction. `damage_objective` is `hit`, so
        //           `total_damage` IS the DoT total and every pin is a pure
        //           DoT number. (The overlay is per-cast: it zeroes the
        //           HIT's `dmg`, never the buff's tick objective, which reads
        //           the un-overlaid effective build.)
        //   poison_proc  on_cast, icd 0, `chance` per fixture — applies the
        //           buff under test. icd 0 + chance 1 = one application per
        //           cast: t=0 (opener) and t=1…20 (filler).
        // This fixture applies its buff from a PROC, and stays that way after
        // P7d — note there is no icd==cooldown coincidence here at all (see
        // the parameters below). It is about STACKS/DoTs, not about how a buff
        // gets applied; it reaches for a proc because until P7d that was the
        // only mechanism, and `ActionDef::apply_buff` cannot express its
        // `chance` gate in any case. Keeping it also keeps the PROC
        // application path covered — `mod action_scoped` pins the action path
        // separately.
        // ══════════════════════════════════════════════════════════════════

        fn dot_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "dot_scale"],
                     "buckets": { "boost": { "fold": "product" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * boost" },
                                   { "name": "dot", "expr": "dmg * 0.5 * boost * dot_scale" } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        fn dot_build() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "dot_scale": 1.0 } }"#).unwrap()
        }

        /// The fixture described above. `tick` is the buff's
        /// `tick_objective`, so one call site can run the SAME layout live
        /// and snapshotted and pin the difference.
        fn dot_simdef(
            on_reapply: ReapplyPolicy,
            max_stacks: u32,
            duration: f64,
            chance: &str,
            tick: Option<TickObjective>,
        ) -> SimDef {
            let mut actions = BTreeMap::new();
            actions.insert(
                "opener".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(1000.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut filler_stats = BTreeMap::new();
            filler_stats.insert("dmg".to_string(), NumOrExpr::Num(0.0));
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: filler_stats,
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "poison".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    bank: None,
                    gather: None,
                    periodic: None,
                    duration: NumOrExpr::Num(duration),
                    max_stacks,
                    on_reapply,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: tick,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "poison_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: chance.into(),
                    icd: 0.0,
                    apply_buff: Some("poison".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            }
        }

        fn dot_rotation() -> Rotation {
            Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "opener".into(),
                        when: None,
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "filler".into(),
                        when: None,
                    },
                ],
            }
        }

        /// Add an `empower` buff that DOUBLES the tick objective (a `+100`
        /// contribution to the `product` bucket `boost`), applied from t=10
        /// onwards and lasting past the end of the fight.
        ///
        /// Proc ORDER matters at t=10, and is deterministic: `SimDef::procs`
        /// is a `BTreeMap` and `sim::compile` preserves its (name) order, so
        /// `empower_proc` rolls BEFORE `poison_proc` at every cast. The t=10
        /// poison application therefore lands in a world where `empower` is
        /// already live, and snapshots the DOUBLED rate.
        fn with_empower(simdef: &mut SimDef) {
            simdef.buffs.insert(
                "empower".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(100.0),
                    contributions: vec![Contribution {
                        bucket: "boost".into(),
                        value: 100.0,
                        event: None,
                        condition: None,
                    }],
                    ..BuffDef::default()
                },
            );
            simdef.procs.insert(
                "empower_proc".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "time >= 10".into(),
                    icd: 0.0,
                    apply_buff: Some("empower".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
        }

        /// Give `poison` itself a `+100` contribution to `boost` — the
        /// product bucket its OWN tick objective reads. Each live stack
        /// then doubles what the NEXT application captures, which is what
        /// makes the capture INSTANT (before or after this application's
        /// refold) observable at all.
        fn with_self_feeding_contribution(simdef: &mut SimDef) {
            simdef.buffs.get_mut("poison").unwrap().contributions = vec![Contribution {
                bucket: "boost".into(),
                value: 100.0,
                event: None,
                condition: None,
            }];
        }

        /// Every fixture here zeroes the filler's `dmg`, so `total_damage`
        /// is the DoT alone and each pin is a pure DoT number. Asserted
        /// rather than assumed, in every test: a phase `stats` override
        /// that names a stat the HIT reads silently un-zeroes it (see the
        /// fixture header — an early draft of this module did exactly
        /// that), and the failure would otherwise show up as an
        /// off-by-hundreds DoT total with no hint of where it came from.
        fn assert_pure_dot(report: &SimReport) {
            assert!(
                close(report.actions["filler"].damage, 0.0),
                "the filler's hit damage must be 0 — got {}, so `total_damage` \
                 is NOT the DoT alone. A phase `stats` override of a stat the \
                 `hit` stage reads (`dmg`) beats the action's `damage.stats` \
                 overlay; override `dot_scale` instead.",
                report.actions["filler"].damage
            );
        }

        // ------------------------------------------------------------------
        // The poison-cadence pin: a snapshot DoT accrues one instance-second
        // of its CAPTURED rate per instance-second live, and the stack count
        // is inherent in the sum of the instances' rates — never multiplied
        // in a second time.
        //
        // `add_independent`, UNBOUNDED (max_stacks 0), duration 4, chance 1
        // with no icd, over a 20s fight: one application per cast, at
        // t=0 (opener) and t=1…20 (filler). Nothing moves the rate, so every
        // instance captures the same R = dmg × 0.5 × boost = 100 × 0.5 × 1
        // = 50/s.
        //
        // Instance-seconds (an instance applied at `a` is live on
        // `[a, a+4)`, clipped at the 20s end):
        //   a = 0…16   17 instances × 4s = 68
        //   a = 17,18,19            3 + 2 + 1 = 6
        //   a = 20     lands exactly at the end and integrates to ZERO
        //   ∫ stacks dt = 74  →  avg_stacks = 74/20 = 3.7
        //   DoT total   = 74 × R = 74 × 50 = 3700, dps = 185
        //
        // The mutation this catches beyond the cadence: a total tick rate of
        // Σ(snapshot rates) × len — the "× stack count" a LIVE objective
        // legitimately needs — would integrate R × ∫ stacks² dt instead.
        // The count is 1, 2, 3 on the first three seconds and a flat 4 from
        // t=3 on, so ∫ stacks² dt = 1 + 4 + 9 + 16×17 = 286 → 14300.
        // ------------------------------------------------------------------
        #[test]
        fn a_snapshot_dot_accrues_74_instance_seconds_of_its_captured_rate() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::AddIndependent,
                0,
                4.0,
                "1",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert_pure_dot(&report);
            assert_eq!(
                report.buffs["poison"].applications, 21,
                "one opener plus one application at each t=1..20"
            );
            assert!(close(report.buffs["poison"].damage, 3700.0));
            assert!(close(report.buffs["poison"].dps, 185.0));
            assert!(
                close(report.buffs["poison"].avg_stacks, 3.7),
                "avg_stacks: got {} — want 74/20 = 3.7",
                report.buffs["poison"].avg_stacks
            );
            assert!(
                close(report.total.total_damage, 3700.0),
                "DoT total: got {} — want 74 instance-seconds × R=50 = 3700 \
                 (14300 would mean the summed rate was ALSO multiplied by the \
                 stack count)",
                report.total.total_damage
            );
            assert!(
                close(report.total.dps, 185.0),
                "dps: got {} — want 3700/20 = 185",
                report.total.dps
            );
        }

        // ------------------------------------------------------------------
        // Snapshot IMMUNITY, against its live control — the pair that proves
        // the flag changes exactly this and nothing else. Same fixture as the
        // 74-instance-second pin, plus `empower` (× 2 on the tick objective)
        // live from t=10.
        //
        // SNAPSHOT — an instance ticks the rate it captured, for ever:
        //   a = 0…9   (10 instances) × 4s × R    = 40 R
        //   a = 10…16  (7 instances) × 4s × 2R   = 56 R
        //   a = 17,18,19  (3+2+1 = 6s) × 2R      = 12 R
        //   total = 108 R = 108 × 50 = 5400
        //
        // LIVE — every live instance ticks the CURRENT rate from t=10 on, so
        // the split is by TIME rather than by instance:
        //   ∫ stacks dt over [0,10)  = 7×4 + 3 + 2 + 1 = 34
        //   ∫ stacks dt over [10,20] = 74 − 34         = 40
        //   total = 34 R + 40 × 2R = 114 R = 5700
        //
        // The two differ by exactly 114 R − 108 R = 6 R — the doubling that
        // instances applied before t=10 collect from t=10 on under live
        // semantics and refuse under snapshot ones. BOTH totals are pinned:
        // either one alone could equally be produced by a fixture that
        // simply never changed the rate.
        // ------------------------------------------------------------------
        #[test]
        fn a_snapshot_instance_ignores_a_later_rate_change_and_the_live_one_does_not() {
            let plan = dot_plan();
            let build = dot_build();
            let run_with = |tick: TickObjective| {
                let mut simdef = dot_simdef(ReapplyPolicy::AddIndependent, 0, 4.0, "1", Some(tick));
                with_empower(&mut simdef);
                let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
                let report = run(
                    &plan,
                    &sim_plan,
                    &build,
                    &twenty_second_dummy(),
                    Mode::Expected,
                )
                .unwrap();
                assert_pure_dot(&report);
                report
            };

            let snap = run_with(TickObjective::snapshot("dot"));
            let live = run_with(TickObjective::live("dot"));

            assert!(
                close(snap.total.total_damage, 5400.0),
                "snapshot total: got {} — want 40R + 56R + 12R = 108 × 50 = \
                 5400 (5700 would mean instances applied before t=10 were \
                 retroactively doubled)",
                snap.total.total_damage
            );
            assert!(
                close(live.total.total_damage, 5700.0),
                "live total: got {} — want 34R + 40×2R = 114 × 50 = 5700 \
                 (5400 would mean the LIVE rate stopped being re-evaluated)",
                live.total.total_damage
            );
            // Same instance trajectory in both: only the RATE differs.
            assert!(
                close(snap.buffs["poison"].avg_stacks, 3.7)
                    && close(live.buffs["poison"].avg_stacks, 3.7),
                "the flag must not move the cadence: {} vs {}",
                snap.buffs["poison"].avg_stacks,
                live.buffs["poison"].avg_stacks
            );
        }

        // ------------------------------------------------------------------
        // Design decision, pinned: under `add_refresh_all` an existing
        // instance's EXPIRY moves to the shared clock but its SNAPSHOT RATE
        // does not. A snapshot rate is captured once, with the window it was
        // captured for, and "ticks unchanged to expiry" means unchanged even
        // when that expiry is later pushed out.
        //
        // `add_refresh_all`, cap 3, duration 100 (nothing expires inside the
        // fight), snapshot dot, applications at t=1 and t=6 only
        // (`chance: "or(time == 1, time == 6)"`). A 10s fight in TWO phases:
        // `early` (5s, the build's `dot_scale` = 1) then `late` (5s, phase
        // stat override `dot_scale` = 2) — so the tick objective is 50/s
        // before t=5 and 100/s after.
        //
        //   t=1  push instance A, rate R = 50            → total rate 50
        //   t=5  phase boundary: the objective is now 2R. A is IMMUNE.
        //   t=6  push instance B, rate 2R = 100, and reset BOTH expiries to
        //        106 — A keeps its 50                    → total rate 150
        //   total = 50 × (6−1) + 150 × (10−6) = 250 + 600 = 850
        //
        // Mutation contrasts: re-snapshotting a refreshed instance would read
        // 100 + 100 = 200/s after t=6 → 1050; live semantics → 200 + 100 +
        // 800 = 1100; Σ(rates) × len → 250 + 1200 = 1450.
        // ------------------------------------------------------------------
        #[test]
        fn add_refresh_all_moves_the_expiry_but_never_the_snapshot_rate() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::AddRefreshAll,
                3,
                100.0,
                "or(time == 1, time == 6)",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "early", "weight": 5 },
                                 { "name": "late",  "weight": 5,
                                   "stats": { "dot_scale": 2.0 } } ] }"#,
            )
            .unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_pure_dot(&report);
            assert!(
                close(
                    report.buffs["poison"].avg_stacks,
                    (1.0 * 5.0 + 2.0 * 4.0) / 10.0
                ),
                "avg_stacks: got {} — 1 instance on [1,6), 2 on [6,10]",
                report.buffs["poison"].avg_stacks
            );
            assert!(
                close(report.total.total_damage, 850.0),
                "DoT total: got {} — want 50×5 + 150×4 = 850 (1050 would mean \
                 the refreshed instance re-snapshotted; 1100 live semantics)",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // The capture INSTANT: a snapshot rate is taken BEFORE this
        // application's own refold, against the world the instance is
        // landing on — not the world it creates. Everywhere else in the
        // module the distinction is invisible, because no other snapshot
        // buff has `contributions`; here `poison` feeds its own tick
        // objective (a `+100` contribution to `boost`, the product bucket
        // `dot` reads), so each live stack doubles what the next
        // application captures.
        //
        // Unbounded `add_independent`, duration 100 (nothing expires inside
        // the fight), applications at t=1 and t=2 only, over 10s:
        //   t=1  0 stacks live → boost 1 → capture R  =  50   rate  50
        //   t=2  1 stack  live → boost 2 → capture 2R = 100   rate 150
        //   total = 50 × (2−1) + 150 × (10−2) = 50 + 1200 = 1250
        //
        // Capturing AFTER the refold instead — i.e. letting the instance
        // see its own contribution — reads 100 at t=1 (1 stack) and 150 at
        // t=2 (2 stacks) for 100 + 250×8 = 2100. That is the mutation this
        // test exists for: the semantics were documented on `apply_buff`
        // and pinned by nothing, exactly as `duration`'s two application
        // paths would have been without their own test.
        //
        // This is also the config-author-facing warning made concrete: a
        // buff whose contributions feed its own tick objective SELF-
        // AMPLIFIES on reapplication, and the amplification is one
        // application behind.
        // ------------------------------------------------------------------
        #[test]
        fn a_snapshot_rate_is_captured_before_its_own_application_folds_in() {
            let plan = dot_plan();
            let build = dot_build();
            let mut simdef = dot_simdef(
                ReapplyPolicy::AddIndependent,
                0,
                100.0,
                "or(time == 1, time == 2)",
                Some(TickObjective::snapshot("dot")),
            );
            with_self_feeding_contribution(&mut simdef);
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_pure_dot(&report);
            assert!(
                close(report.buffs["poison"].avg_stacks, 1.7),
                "avg_stacks: got {} — 1 instance on [1,2), 2 on [2,10]",
                report.buffs["poison"].avg_stacks
            );
            assert!(
                close(report.total.total_damage, 1250.0),
                "DoT total: got {} — want 50×1 + 150×8 = 1250, each rate \
                 captured against the stacks live BEFORE its own application \
                 (2100 would mean the capture happened after the refold, with \
                 the new instance already folded in)",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // `add_refresh_all` AT THE CAP with a snapshot tick: the application
        // is discarded RATE-WISE (no instance is added, so nothing captures)
        // while the shared clock still resets. A capped stack can therefore
        // ride an old snapshot indefinitely — the most surprising corner of
        // this policy, and the one arm of the fold gate the other fixtures
        // never reach.
        //
        // Cap 1 (so the second application is at the cap), duration 8,
        // applications at t=1 and t=6, two 5s phases (`dot_scale` 1 → 2):
        //   t=1  push instance A, rate R = 50, expires 9
        //   t=5  phase boundary: the objective is now 2R. A is immune.
        //   t=6  AT CAP — nothing is pushed, so the 2R the application would
        //        have captured is DISCARDED; A's expiry moves to 14
        //   total = 50 × (10−1) = 450
        //
        // Contrasts, all measured:
        //   650  the at-cap application re-captured onto the standing
        //        instance AND refolded — A would tick 50 on [1,6) and 100
        //        on [6,10]
        //   450  (silently correct-looking!) the same re-capture WITHOUT a
        //        refold: `tick_rate` is cached, and at the cap nothing
        //        refolds it, so the total never moves. Only the
        //        `snapshot buff's total tick rate moved without a refold`
        //        assertion in `apply_buff` catches that one — it fires in
        //        debug, and this test passes in release. That assertion is
        //        the guard here, not the number.
        //   400  the shared clock did NOT reset at the cap: A falls off at
        //        its original 9. Caught one assertion earlier, by
        //        `avg_stacks` reading 0.8 against 0.9.
        //
        // NB the fold gate's `AddRefreshAll => false` arm is deliberately
        // NOT a mutation target: flipping it to `true` runs a flush/refold
        // that recomputes the SAME sum, so it is an equivalent mutation.
        // `false` there is a cost decision, not a correctness one — what
        // needs pinning is the SEMANTIC above, which is what this test does.
        // ------------------------------------------------------------------
        #[test]
        fn add_refresh_all_at_the_cap_discards_the_rate_and_keeps_the_old_snapshot() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::AddRefreshAll,
                1,
                8.0,
                "or(time == 1, time == 6)",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "early", "weight": 5 },
                                 { "name": "late",  "weight": 5,
                                   "stats": { "dot_scale": 2.0 } } ] }"#,
            )
            .unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_pure_dot(&report);
            assert!(
                close(report.buffs["poison"].avg_stacks, 0.9),
                "avg_stacks: got {} — one instance on [1,10], never two",
                report.buffs["poison"].avg_stacks
            );
            assert!(
                close(report.total.total_damage, 450.0),
                "DoT total: got {} — want 50 × 9 = 450: at the cap the \
                 incoming 2R is discarded but the shared clock still resets \
                 (650 would mean it re-captured and refolded; 400 that the \
                 expiry did not move)",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // `refresh` — the 0.2.0 binary buff — with a SNAPSHOT tick objective:
        // the single instance is REPLACED on every application, so it
        // re-captures the rate, up or down. This is the fold-gate case a
        // count-only gate misses: the count stands still at 1 while the
        // summed rate moves.
        //
        // Duration 8, applications at t=1 and t=6, the same two 5s phases
        // whose `dot_scale` override sets what each application captures:
        //   RISING  (1 → 2): 50 × (6−1) + 100 × (10−6) = 250 + 400 = 650
        //   FALLING (2 → 1): 100 × 5    + 50 × 4       = 500 + 200 = 700
        //
        // Mutations:
        //   650 → 450  the instance-SET change went unrefolded, so the
        //              integrator keeps billing the old 50/s to the end.
        //              (In a debug build the `snapshot buff's total tick
        //              rate moved without a refold` assertion in
        //              `apply_buff` fires first; 450 is what a release
        //              build reads.)
        //   700 → 800  `refresh` kept the incumbent's higher rate — i.e. it
        //              had quietly become `strongest`, which is exactly the
        //              number that policy's FALLING pin reads on this very
        //              layout
        // ------------------------------------------------------------------
        #[test]
        fn refresh_recaptures_the_snapshot_rate_on_every_reapplication() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::Refresh,
                1,
                8.0,
                "or(time == 1, time == 6)",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let total = |early: f64, late: f64| {
                let scenario: Scenario = serde_json::from_str(&format!(
                    r#"{{ "phases": [ {{ "name": "early", "weight": 5,
                                         "stats": {{ "dot_scale": {early} }} }},
                                      {{ "name": "late",  "weight": 5,
                                         "stats": {{ "dot_scale": {late} }} }} ] }}"#
                ))
                .unwrap();
                let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
                assert_pure_dot(&report);
                report.total.total_damage
            };

            let rising = total(1.0, 2.0);
            let falling = total(2.0, 1.0);
            assert!(
                close(rising, 650.0),
                "rising: got {rising} — want 50×5 + 100×4 = 650 (450 would \
                 mean the re-capture never reached the tick integrator)"
            );
            assert!(
                close(falling, 700.0),
                "falling: got {falling} — want 100×5 + 50×4 = 700; `refresh` \
                 replaces UNCONDITIONALLY (800 would mean it kept the higher \
                 rate, i.e. behaved like `strongest`)"
            );
        }

        // ------------------------------------------------------------------
        // `add_independent` AT THE CAP with a snapshot tick: the eviction
        // swaps one captured rate for another while the COUNT stands still —
        // the second fold-gate case, and the one where WHICH instance is
        // evicted becomes visible in the damage total rather than only in
        // `avg_stacks`.
        //
        // Cap 2, duration 8, applications at t=1, t=2 and t=6; two 5s phases
        // (`dot_scale` 1 → 2, so applications before t=5 capture R=50 and
        // after it 2R=100):
        //   t=1  push A(rate 50, expires 9)                 → rate  50
        //   t=2  push B(rate 50, expires 10) — now AT CAP    → rate 100
        //   t=6  at the cap: evict the EARLIEST-EXPIRING (A, at 9), push
        //        C(rate 100, expires 14)                     → rate 150
        //   total = 50×(2−1) + 100×(6−2) + 150×(10−6)
        //         = 50 + 400 + 600 = 1050
        //
        // Mutations:
        //   1050 → 850   the eviction went unrefolded (rate stuck at 100)
        //   1050 → 1000  evicting the NEWEST (B) instead of the
        //                earliest-expiring: the summed rate is the same 150
        //                (A and B both captured 50), but A then falls off at
        //                its own expiry of 9 and the last second ticks 100
        //                rather than 150.
        // ------------------------------------------------------------------
        #[test]
        fn add_independent_refolds_the_summed_rate_when_it_evicts_at_the_cap() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::AddIndependent,
                2,
                8.0,
                "or(time == 1, or(time == 2, time == 6))",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "early", "weight": 5 },
                                 { "name": "late",  "weight": 5,
                                   "stats": { "dot_scale": 2.0 } } ] }"#,
            )
            .unwrap();

            let report = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();

            assert_pure_dot(&report);
            assert!(
                close(report.total.total_damage, 1050.0),
                "DoT total: got {} — want 50 + 400 + 600 = 1050 (850 would \
                 mean the eviction at the cap never refolded the summed rate)",
                report.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // `strongest` (PoE2 ignite): an application replaces the incumbent
        // only when its snapshot rate is STRICTLY higher; a loser is
        // discarded whole — rate AND expiry.
        //
        // One layout, three scenarios. Duration 8, applications at t=1 and
        // t=6 (`chance: "or(time == 1, time == 6)"`), a 10s fight in two 5s
        // phases whose `dot_scale` override sets what each application
        // captures (NOT `dmg` — see the fixture header: a phase override of
        // a stat the `hit` stage reads would un-zero the filler's damage):
        //
        //   RISING  (1 → 2): t=1 captures R=50 (expires 9); at t=6 the
        //     incoming 2R=100 wins and REPLACES — new window, expires 14.
        //     total = 50×(6−1) + 100×(10−6) = 250 + 400 = 650
        //   FALLING (2 → 1): t=1 captures 2R=100 (expires 9); at t=6 the
        //     incoming 50 LOSES and is discarded — the incumbent keeps both
        //     its rate and its expiry, so it falls off at 9 and the last
        //     second of the fight has no DoT at all.
        //     total = 100 × (9−1) = 800
        //   TIE     (no change):  both applications capture R=50. "Strictly
        //     higher" fails on a tie, so the t=6 application loses and the
        //     window still ends at 9.
        //     total = 50 × (9−1) = 400
        //
        // Each pin discriminates one mutation the others do not:
        //   FALLING = 900  → a losing application refreshed the expiry
        //                    (window to 14, clipped at the 10s end)
        //   FALLING = 700  → the loser replaced anyway (100×5 + 50×4)
        //   TIE     = 450  → the comparison is `>=`, not `>`
        //   RISING  = 400  → the winner did NOT replace either, leaving the
        //                    t=1 instance to tick 50 to its own expiry at 9
        // ------------------------------------------------------------------
        #[test]
        fn strongest_replaces_only_on_a_strictly_higher_rate_and_a_loser_keeps_nothing() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::Strongest,
                1,
                8.0,
                "or(time == 1, time == 6)",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let two_phases = |early: &str, late: &str| -> Scenario {
                serde_json::from_str(&format!(
                    r#"{{ "phases": [ {{ "name": "early", "weight": 5, "stats": {early} }},
                                      {{ "name": "late",  "weight": 5, "stats": {late} }} ] }}"#
                ))
                .unwrap()
            };
            let total = |scenario: &Scenario| {
                let report = run(&plan, &sim_plan, &build, scenario, Mode::Expected).unwrap();
                assert_pure_dot(&report);
                report.total.total_damage
            };

            let rising = total(&two_phases(
                r#"{ "dot_scale": 1.0 }"#,
                r#"{ "dot_scale": 2.0 }"#,
            ));
            let falling = total(&two_phases(
                r#"{ "dot_scale": 2.0 }"#,
                r#"{ "dot_scale": 1.0 }"#,
            ));
            let tie = total(&two_phases(
                r#"{ "dot_scale": 1.0 }"#,
                r#"{ "dot_scale": 1.0 }"#,
            ));

            assert!(
                close(rising, 650.0),
                "rising: got {rising} — want 50×5 + 100×4 = 650 (400 would \
                 mean the stronger application did not replace)"
            );
            assert!(
                close(falling, 800.0),
                "falling: got {falling} — want 100×8 = 800, the incumbent's \
                 ORIGINAL window (900 would mean the losing application \
                 refreshed the expiry; 700 that it replaced anyway)"
            );
            assert!(
                close(tie, 400.0),
                "tie: got {tie} — want 50×8 = 400; a tie is not STRICTLY \
                 higher, so the incumbent stands (450 would mean `>=`)"
            );
        }

        // ------------------------------------------------------------------
        // `Sim::eval_objective`'s `world` parameter, pinned directly at the
        // unit level (a parameter whose interesting branch no test reaches
        // is the documented-but-unpinned hazard the P7 record names).
        //
        // Against the same fixture: `dot = dmg × 0.5 × boost × dot_scale`,
        // so the effective build (dmg 100) in the live phase reads 50. A
        // snapshot world REPLACES BOTH halves (P8c — one world): its build
        // (dmg 300 → 150 in the same phase) AND its phase (a `dot_scale: 2`
        // phase override → 300) — either half read live instead of from
        // the snapshot breaks one of the two literals.
        // ------------------------------------------------------------------
        #[test]
        fn eval_objective_reads_the_snapshot_world_when_given_one_and_the_live_one_when_not() {
            let plan = dot_plan();
            let build = dot_build();
            let simdef = dot_simdef(
                ReapplyPolicy::AddIndependent,
                0,
                4.0,
                "0",
                Some(TickObjective::snapshot("dot")),
            );
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 10 } ] }"#).unwrap();
            let scratch = SimScratch::new(&plan, &sim_plan);
            let mut sim = Sim::new(
                &plan, &sim_plan, &build, &scenario, 10.0, scratch, None, // EV mode
            )
            .unwrap();
            let obj = sim_plan.buffs[0]
                .tick_objective
                .expect("the fixture's only buff ticks `dot`")
                .objective;

            assert!(
                close(sim.eval_objective(obj, None).unwrap(), 50.0),
                "`None` must read the live world: dmg 100 × 0.5 = 50"
            );

            let overlaid: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 300.0, "dot_scale": 1.0 } }"#).unwrap();
            let same_phase = WorldSnapshot {
                build: overlaid.clone(),
                phase: sim.effective_phase.clone(),
                damage: None,
            };
            assert!(
                close(sim.eval_objective(obj, Some(&same_phase)).unwrap(), 150.0),
                "the snapshot's BUILD must be read: dmg 300 × 0.5 = 150 (50 \
                 would mean the world was accepted and ignored)"
            );

            let boosted_phase: Phase = serde_json::from_str(
                r#"{ "name": "p", "weight": 10, "stats": { "dot_scale": 2.0 } }"#,
            )
            .unwrap();
            let other_phase = WorldSnapshot {
                build: overlaid,
                phase: boosted_phase,
                damage: None,
            };
            assert!(
                close(sim.eval_objective(obj, Some(&other_phase)).unwrap(), 300.0),
                "the snapshot's PHASE must be read too (P8c): dmg 300 × 0.5 \
                 × dot_scale 2 = 300 (150 would mean the phase half is \
                 still live)"
            );
        }

        // ------------------------------------------------------------------
        // EV/MC agreement on instance TOTALS (the P6 discipline, and the P7
        // spec's gate for snapshot DoTs). Unbounded `add_independent`,
        // duration 4, snapshot dot, applied by an `on_hit` proc at chance 0.5
        // against the filler's 1 hit/s cadence over 40s.
        //
        // EV, exactly — the accumulator crosses on every second hit, so
        // applications land at t=2,4,…,40 and an instance applied at `a` is
        // live on `[a, a+4)`:
        //   a = 2…36 (18 instances) × 4s = 72, a = 38 → 2, a = 40 → 0
        //   ∫ stacks dt = 74  →  avg_stacks 1.85 (the same 74 the P7c-T1
        //   steady-state pin hand-works), total = 74 × R = 74 × 50 = 3700.
        //
        // MC rolls each hit exactly and ramps in faster (its first
        // application can land at t=1), so its expected integral is 75 →
        // 3750, 1.35% above EV. The gate is 3%: a real divergence of the
        // kind the P6 review's ICD-bound regime showed (+48%) fails it.
        //
        // The rate never moves here, so EV/MC agreement on the TOTAL is
        // agreement on the instance trajectory times a constant — which is
        // exactly the claim, and it is checked in the mode where the
        // instances are rolled rather than accumulated.
        // ------------------------------------------------------------------
        #[test]
        fn snapshot_dot_totals_agree_between_ev_and_monte_carlo() {
            let plan = dot_plan();
            let build = dot_build();
            let scenario: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 40 } ] }"#).unwrap();
            let mut simdef = dot_simdef(
                ReapplyPolicy::AddIndependent,
                0,
                4.0,
                "0.5",
                Some(TickObjective::snapshot("dot")),
            );
            simdef.procs.get_mut("poison_proc").unwrap().trigger = Trigger::OnHit;
            let sim_plan = sim_compile(&plan, &simdef, &dot_rotation()).unwrap();
            let mc = || {
                run(
                    &plan,
                    &sim_plan,
                    &build,
                    &scenario,
                    Mode::MonteCarlo {
                        iterations: 2_000,
                        seed: 7,
                    },
                )
                .unwrap()
            };

            let ev = run(&plan, &sim_plan, &build, &scenario, Mode::Expected).unwrap();
            assert_pure_dot(&ev);
            let a = ev.total.total_damage;
            assert!(
                close(a, 3700.0) && close(ev.buffs["poison"].avg_stacks, 1.85),
                "EV total {a} / avg_stacks {} — want the hand-worked 74 \
                 instance-seconds × R=50 = 3700 at 74/40 = 1.85",
                ev.buffs["poison"].avg_stacks
            );

            let first = mc();
            let b = first.total.total_damage;
            let rel_err = (b - a).abs() / a;
            assert!(
                rel_err < 0.03,
                "EV total {a} vs MC mean {b}, relative error {rel_err} — the \
                 modes must agree on the snapshot-DoT total"
            );
            // Same seed, byte-identical: no RNG draw was reordered.
            assert_eq!(
                b,
                mc().total.total_damage,
                "same-seed MC must be byte-identical"
            );
        }
    }
    // ══════════════════════════════════════════════════════════════════
    // P7d — action-scoped effects: `ActionDef::apply_buff` and the
    // `ProcDef::actions` trigger filter.
    //
    // THREE plans, each earning its place — every pin below names which:
    //   `scoped_plan`  hit = dmg × boost,  dot = dmg × 0.5 × dot_scale.
    //       `boost` is a PRODUCT bucket, so one `+100` contribution
    //       DOUBLES the hit; `dot` deliberately does NOT read it, so a
    //       capture's arithmetic is independent of what is live. No
    //       events, so EV and MC agree on damage by construction and the
    //       MC fixture's RNG stream is attributable to proc rolls alone.
    //       build: dmg = 100, dot_scale = 1 → hit 100, dot rate R = 50/s.
    //   `boosted_dot_plan`  the same, except dot = dmg × 0.5 × boost — the
    //       one shape in which a `boost` contribution moves a CAPTURED
    //       rate, which is what the frozen-overlay pins need.
    //   `crit_plan`  hit = dmg × event_factors, branched, one `crit` event
    //       — the only plan here that samples, needed for `on_crit`
    //       triggers and for making an RNG draw observable.
    //
    // Fixture style: EXHAUSTIVE struct literals, matching the other ~50 in
    // this file rather than `..Default::default()`. The point is the one
    // `simdef::tests::action_def_serde_defaults_and_derived_default_agree_field_for_field`
    // makes — a new config field should force every fixture to be re-read,
    // and `..default()` quietly opts a fixture out of that.
    // ══════════════════════════════════════════════════════════════════
    mod action_scoped {
        use super::*;

        fn scoped_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "dot_scale"],
                     "conditions": ["focused"],
                     "buckets": { "boost": { "fold": "product" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * boost" },
                                   { "name": "dot", "expr": "dmg * 0.5 * dot_scale" } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        fn scoped_build() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "dot_scale": 1.0 } }"#).unwrap()
        }

        /// As `scoped_plan`, but the DoT objective reads the `boost`
        /// bucket — so a `+100` contribution doubles the rate a snapshot
        /// instance captures. That is the only way to observe WHICH build
        /// a capture read, which is what the frozen-overlay pins are
        /// about.
        fn boosted_dot_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "buckets": { "boost": { "fold": "product" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * boost" },
                                   { "name": "dot", "expr": "dmg * 0.5 * boost" } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        fn boosted_dot_build() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
        }

        /// As `boosted_dot_plan`, but the DoT rate ALSO reads a
        /// `marked` CONDITION. That is the third axis: a capture reads a
        /// frozen BUILD (so `boost` is frozen) against the LIVE effective
        /// phase (so `marked` is not). Nothing else can tell the two
        /// apart, which is why this fixture exists.
        fn marked_dot_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "conditions": ["marked"],
                     "buckets": { "boost": { "fold": "product" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * boost" },
                                   { "name": "dot",
                                     "expr": "dmg * 0.5 * boost * (1 + marked)" } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        /// Drives BOTH axes at once: `+100` to the product bucket `boost`
        /// (a contribution — frozen for a same-list capture) and the
        /// condition `marked = 1.0` (live for one). Same magnitude on
        /// each, so `marked_dot_plan`'s rate doubles per axis and the two
        /// are individually readable off the total.
        fn mark_buff(duration: f64) -> BuffDef {
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration: NumOrExpr::Num(duration),
                contributions: vec![Contribution {
                    bucket: "boost".into(),
                    value: 100.0,
                    event: None,
                    condition: None,
                }],
                conditions: [("marked".to_string(), 1.0)].into_iter().collect(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
            }
        }

        /// A BRANCHED plan: `hit = dmg × event_factors` with a `crit`
        /// event whose factor is 2. Two fixtures need it — `on_crit` has
        /// no meaning without a crit event (`Plan::crit_chance` fail-softs
        /// to `0.0`), and an RNG draw is only OBSERVABLE when something
        /// samples.
        fn crit_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "crit_chance"],
                     "events": { "crit": { "chance": "crit_chance / 100",
                                            "factor": "2" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        /// `crit_chance` 100 makes EV's `on_crit` weight exactly `1.0`, so
        /// an `on_crit` proc's fire count is the plain cast count and the
        /// trigger-filter pin stays hand-workable.
        fn crit_build() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 100.0 } }"#).unwrap()
        }

        fn dummy(seconds: u32) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
            ))
            .unwrap()
        }

        fn only(action: &str) -> Rotation {
            Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: action.into(),
                    when: None,
                }],
            }
        }

        fn ev_with(
            plan: &Plan,
            build: &BuildState,
            simdef: &SimDef,
            rotation: &Rotation,
            seconds: u32,
        ) -> SimReport {
            let sim_plan = sim_compile(plan, simdef, rotation).unwrap();
            run(plan, &sim_plan, build, &dummy(seconds), Mode::Expected).unwrap()
        }

        fn ev(plan: &Plan, simdef: &SimDef, rotation: &Rotation, seconds: u32) -> SimReport {
            ev_with(plan, &scoped_build(), simdef, rotation, seconds)
        }

        /// An action with no damage effect — the shape `apply_buff` exists
        /// for, and the one the D4 example's `frost_nova` now uses.
        fn utility(cast_time: &str, cooldown: f64, apply_buff: Vec<String>) -> ActionDef {
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some(cast_time.into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(cooldown),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: None,
                apply_buff,
                effects: Vec::new(),
            }
        }

        /// A damaging action. `stats` is its `damage.stats` overlay —
        /// empty means "no override", so the overlay build equals the
        /// effective build.
        fn damaging(
            cast_time: &str,
            cooldown: f64,
            stats: BTreeMap<String, NumOrExpr>,
            apply_buff: Vec<String>,
        ) -> ActionDef {
            ActionDef {
                gcd: None,
                crit_rolls: None,
                travel: None,
                free_cast_procs: false,
                extra: Default::default(),
                measure: None,
                cast_time: Some(cast_time.into()),
                segments: Vec::new(),
                cooldown: NumOrExpr::Num(cooldown),
                cost: BTreeMap::new(),
                gain: BTreeMap::new(),
                damage: Some(ActionDamage {
                    extra: Default::default(),
                    stats,
                }),
                apply_buff,
                effects: Vec::new(),
            }
        }

        /// A plain timed buff: no contributions, no conditions, no tick.
        fn plain_buff(duration: f64) -> BuffDef {
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration: NumOrExpr::Num(duration),
                contributions: Vec::new(),
                conditions: BTreeMap::new(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
            }
        }

        /// `+100` to the PRODUCT bucket `boost` — doubles whatever reads
        /// it, for as long as it is live.
        fn empower_buff(duration: f64) -> BuffDef {
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration: NumOrExpr::Num(duration),
                contributions: vec![Contribution {
                    bucket: "boost".into(),
                    value: 100.0,
                    event: None,
                    condition: None,
                }],
                conditions: BTreeMap::new(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
            }
        }

        /// A snapshot DoT: each instance ticks the `dot` rate it captured
        /// at its own application.
        fn snapshot_buff(duration: f64) -> BuffDef {
            BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                bank: None,
                gather: None,
                periodic: None,
                duration: NumOrExpr::Num(duration),
                contributions: Vec::new(),
                conditions: BTreeMap::new(),
                tick_objective: Some(TickObjective::snapshot("dot")),
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
            }
        }

        // ------------------------------------------------------------------
        // (a) The headline: a buff window driven by an action ALONE, with no
        // proc anywhere in the config — the thing rtce 0.2.0 could not
        // express, and the reason the `icd == cooldown` trick existed.
        //
        // `pulse` is instant (cast_time 0) with a 10s cooldown and is the
        // only rule, so it casts at t=0 and t=10 (the decision the t=20 wake
        // would drive never happens — the run loop stops at `duration`, see
        // the module docs on the `End` boundary). Each cast opens a 4s
        // `window`:
        //   [0,4) and [10,14)  →  uptime = (4 + 4) / 20 = 0.4
        // The buff drives `focused`, and the scenario asserts no static
        // uptime for it, so the condition's 0.4 is COMPUTED end-to-end —
        // exactly the shape `examples/diablo4_rotation.rs` now uses.
        //
        // Mutation contrast: an `apply_buff` the executor ignores leaves all
        // three numbers at 0.0.
        // ------------------------------------------------------------------
        #[test]
        fn apply_buff_alone_drives_a_hand_worked_uptime_with_no_proc_defined() {
            let plan = scoped_plan();
            let mut actions = BTreeMap::new();
            actions.insert(
                "pulse".to_string(),
                utility("0", 10.0, vec!["window".into()]),
            );
            let mut window = plain_buff(4.0);
            window.conditions.insert("focused".to_string(), 1.0);
            let mut buffs = BTreeMap::new();
            buffs.insert("window".to_string(), window);
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };

            let report = ev(&plan, &simdef, &only("pulse"), 20);

            assert_eq!(report.actions["pulse"].casts, 2, "casts at t=0 and t=10");
            assert!(
                report.proc_counts.is_empty(),
                "this config defines no proc at all — that is the point"
            );
            assert!(
                close(report.buffs["window"].uptime, 0.4),
                "uptime: got {} — want (4 + 4) / 20 = 0.4",
                report.buffs["window"].uptime
            );
            assert!(
                close(report.buffs["window"].avg_stacks, 0.4),
                "avg_stacks: got {} — one instance for 8 of 20 seconds",
                report.buffs["window"].avg_stacks
            );
            assert!(
                close(report.condition_uptime["focused"], 0.4),
                "condition uptime: got {} — the buff is `focused`'s only source",
                report.condition_uptime["focused"]
            );
        }

        // ------------------------------------------------------------------
        // Ordering, half 1: an action-applied buff lands AFTER this cast's
        // own damage has been measured and credited — a cast never benefits
        // from the buff it applies (the same rule `ActionDamage::stats`
        // states for procs).
        //
        // `strike` (1s cast, hit = dmg × boost = 100) applies `empower`,
        // whose `+100` contribution to the PRODUCT bucket `boost` doubles
        // the hit. Casts complete at t=1..5 (the 5th starts at t=4 and
        // completes exactly at `duration`), and `empower` lasts 100s, so:
        //   t=1  unbuffed  100
        //   t=2..5  buffed  4 × 200 = 800
        //   total = 900, dps = 900/5 = 180
        // Applied BEFORE the damage instead, every cast would read 200 →
        // 1000.
        // ------------------------------------------------------------------
        #[test]
        fn an_action_applied_buff_does_not_amplify_the_cast_that_applied_it() {
            let plan = scoped_plan();
            let mut actions = BTreeMap::new();
            actions.insert(
                "strike".to_string(),
                damaging("1", 0.0, BTreeMap::new(), vec!["empower".into()]),
            );
            let mut buffs = BTreeMap::new();
            buffs.insert("empower".to_string(), empower_buff(100.0));
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };

            let report = ev(&plan, &simdef, &only("strike"), 5);

            assert_eq!(report.actions["strike"].casts, 5);
            assert!(
                close(report.total.total_damage, 900.0),
                "total: got {} — want 100 (first cast, unbuffed) + 4 × 200 = \
                 900; 1000 would mean the buff landed before its own cast's \
                 damage",
                report.total.total_damage
            );
            assert!(close(report.total.dps, 180.0), "got {}", report.total.dps);
        }

        // ------------------------------------------------------------------
        // Ordering, half 2 (the intra-instant decision this task owns): an
        // action-applied buff lands BEFORE any of this cast's proc rolls, so
        // a proc's `chance` expression SEES it. Intrinsic effects resolve
        // before triggered ones, which also means the whole `apply_buff` list
        // precedes the whole proc batch and never interleaves with the procs'
        // (BTreeMap name) order.
        //
        // `strike` is a 1s cast on a 1000s cooldown — exactly ONE cast,
        // completing at t=1 in a 3s fight — and applies `window`. The proc
        // `gate` rolls `on_cast` with `chance` = `buff.window`, so its whole
        // behavior is the ordering question:
        //   apply_buff first → chance 1 → gate fires once
        //   procs first      → chance 0, and there is no second cast to try
        //                      again on → gate never fires
        // ------------------------------------------------------------------
        #[test]
        fn a_procs_chance_sees_the_buff_the_same_cast_applied() {
            let plan = scoped_plan();
            let mut actions = BTreeMap::new();
            actions.insert(
                "strike".to_string(),
                damaging("1", 1000.0, BTreeMap::new(), vec!["window".into()]),
            );
            let mut buffs = BTreeMap::new();
            buffs.insert("window".to_string(), plain_buff(100.0));
            buffs.insert("mark".to_string(), plain_buff(100.0));
            let mut procs = BTreeMap::new();
            procs.insert(
                "gate".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "buff.window".into(),
                    icd: 0.0,
                    apply_buff: Some("mark".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            };

            let report = ev(&plan, &simdef, &only("strike"), 3);

            assert_eq!(report.actions["strike"].casts, 1, "one cast, at t=1");
            assert_eq!(
                report.proc_counts["gate"], 1,
                "the proc's `chance` reads `buff.window`, which the SAME cast \
                 applied — 0 would mean procs roll before `apply_buff`"
            );
        }

        // ------------------------------------------------------------------
        // Ordering, half 3: the list is applied in SOURCE order, and a name
        // repeated in it is applied that many times.
        //
        // This is also HALF ONE of the asymmetry pinned by
        // `a_snapshot_capture_is_frozen_across_the_list_on_both_action_paths`
        // below: a `duration` expression reads sim STATE through the slot
        // array, which `Sim::apply_buff` refreshes per entry, so it IS
        // sequential — a later entry sees earlier entries' STACK COUNTS. A
        // snapshot MAGNITUDE reads a BUILD, and that build is frozen for the
        // whole list. Same list, two different rules, both deliberate.
        //
        // `pulse` (instant, 1000s cooldown → one cast at t=0) lists
        // `["gate", "gate", "timed"]` — deliberately NOT a palindrome, so
        // reversing the traversal is observable:
        //   `gate`  duration 3, `add_independent`, unbounded
        //   `timed` duration `"2 * (1 + stacks.gate)"` — an expression whose
        //           value is exactly "how many `gate` instances were already
        //           live when I landed"
        // In source order: gate, gate (2 instances, both expiring at t=3),
        // then `timed` reads stacks.gate = 2 and takes duration 6. Over a
        // 10s fight:
        //   gate   uptime 3/10 = 0.3, avg_stacks 2 × 3 / 10 = 0.6
        //   timed  uptime 6/10 = 0.6
        // Three mutations this catches, each landing on a DIFFERENT number:
        // deduping the list → gate avg_stacks 0.3 (and `timed` 4/10 = 0.4);
        // reversing the traversal → `timed` lands first at stacks.gate = 0,
        // duration 2 → uptime 0.2; dropping the repeat entirely → both.
        // ------------------------------------------------------------------
        #[test]
        fn apply_buff_applies_the_list_in_order_and_a_repeat_applies_twice() {
            let plan = scoped_plan();
            let mut actions = BTreeMap::new();
            actions.insert(
                "pulse".to_string(),
                utility(
                    "0",
                    1000.0,
                    vec!["gate".into(), "gate".into(), "timed".into()],
                ),
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "gate".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(3.0),
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                    max_stacks: 0,
                    on_reapply: ReapplyPolicy::AddIndependent,
                },
            );
            buffs.insert(
                "timed".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Expr("2 * (1 + stacks.gate)".into()),
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };

            let report = ev(&plan, &simdef, &only("pulse"), 10);

            assert!(
                close(report.buffs["gate"].avg_stacks, 0.6),
                "gate avg_stacks: got {} — want 2 instances × 3s / 10 = 0.6 \
                 (0.3 would mean the repeated name was applied once)",
                report.buffs["gate"].avg_stacks
            );
            assert!(
                close(report.buffs["gate"].uptime, 0.3),
                "gate uptime: got {}",
                report.buffs["gate"].uptime
            );
            assert!(
                close(report.buffs["timed"].uptime, 0.6),
                "timed uptime: got {} — its duration read `stacks.gate` = 2, \
                 so 6/10 = 0.6 (0.2 would mean it was applied BEFORE the two \
                 `gate`s that precede it in the list; 0.4 that they were \
                 deduped to one)",
                report.buffs["timed"].uptime
            );
        }

        // ------------------------------------------------------------------
        // Decisions 1 and 2, pinned as each other's control.
        //
        // An action-applied SNAPSHOT DoT captures under the CASTING ACTION's
        // overlay — the effective build with that action's `damage.stats`
        // applied — because a PoE2 ailment inherits the magnitude of the hit
        // that applied it. The PROC path is deliberately left on the plain
        // effective build (P7c-T2's `None`, still load-bearing for its own
        // pins).
        //
        // Same fixture both ways: `strike` is a 2s cast on a 1000s cooldown
        // (exactly one cast, completing at t=2 of a 10s fight) whose
        // `damage.stats` overrides `dmg` to 300. `ail` snapshots `dot` and
        // lasts 100s, so it ticks its captured rate over [2, 10] = 8s. This
        // is `scoped_plan`, where `dot = dmg × 0.5 × dot_scale` and so reads
        // the OVERLAID `dmg` but nothing else:
        //   hit  = dmg × boost = 300 × 1                       = 300
        //   ACTION-applied  R = 300 × 0.5 × 1 = 150 → 8 × 150   = 1200
        //     total 1500
        //   PROC-applied    R = 100 × 0.5 × 1 =  50 → 8 ×  50   =  400
        //     total 700
        // The two totals ARE the mutation contrast: 700 from the action path
        // would mean the overlay was dropped, 1500 from the proc path would
        // mean the proc path was switched to the overlay behind P7c-T2's
        // back.
        // ------------------------------------------------------------------
        #[test]
        fn an_action_applied_snapshot_captures_the_overlay_and_a_proc_applied_one_does_not() {
            let plan = scoped_plan();
            let build_simdef = |by_action: bool| {
                let mut stats = BTreeMap::new();
                stats.insert("dmg".to_string(), NumOrExpr::Num(300.0));
                let mut actions = BTreeMap::new();
                actions.insert(
                    "strike".to_string(),
                    damaging(
                        "2",
                        1000.0,
                        stats,
                        if by_action {
                            vec!["ail".into()]
                        } else {
                            Vec::new()
                        },
                    ),
                );
                let mut buffs = BTreeMap::new();
                buffs.insert("ail".to_string(), snapshot_buff(100.0));
                let mut procs = BTreeMap::new();
                if !by_action {
                    procs.insert(
                        "ail_proc".to_string(),
                        ProcDef {
                            extra: Default::default(),
                            rolls: None,
                            seen: None,
                            trigger: Trigger::OnCast,
                            chance: "1".into(),
                            icd: 0.0,
                            apply_buff: Some("ail".into()),
                            effects: Vec::new(),
                            cast_action: None,
                            actions: None,
                        },
                    );
                }
                SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs,
                    damage_objective: "hit".into(),
                }
            };

            let by_action = ev(&plan, &build_simdef(true), &only("strike"), 10);
            let by_proc = ev(&plan, &build_simdef(false), &only("strike"), 10);

            // Same cast, same window, same hit — only the captured rate can
            // differ between the two runs.
            for (label, r) in [("action", &by_action), ("proc", &by_proc)] {
                assert_eq!(r.actions["strike"].casts, 1, "{label}");
                assert!(
                    close(r.actions["strike"].damage, 300.0),
                    "{label}: the hit itself is the overlaid 300 either way, got {}",
                    r.actions["strike"].damage
                );
                assert!(close(r.buffs["ail"].uptime, 0.8), "{label}: [2,10] of 10s");
            }

            assert!(
                close(by_action.total.total_damage, 1500.0),
                "action-applied: got {} — want 300 hit + 8s × R=150 (the \
                 overlay's dmg 300) = 1500; 700 would mean the capture read \
                 the un-overlaid effective build",
                by_action.total.total_damage
            );
            assert!(
                close(by_proc.total.total_damage, 700.0),
                "proc-applied: got {} — want 300 hit + 8s × R=50 (the \
                 effective build) = 700; 1500 would mean the PROC path \
                 started passing an overlay, which P7d deliberately did not \
                 change",
                by_proc.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // The build a snapshot capture reads is FROZEN for the whole
        // `apply_buff` list, and — this is the half that was wrong before the
        // P7d review — frozen identically on BOTH action paths.
        //
        // `boosted_dot_plan`, where `dot = dmg × 0.5 × boost`, so a `+100`
        // contribution to the PRODUCT bucket `boost` DOUBLES a captured rate.
        // Both actions are 2s casts on a 1000s cooldown (one cast, completing
        // at t=2 of a 10s fight) and both list `["empower", "ail"]` — a
        // contribution followed by a snapshot DoT that would read it:
        //   `empower` +100 to `boost`, 100s
        //   `ail`     snapshot `dot`, 100s → ticks over [2,10] = 8s
        //
        // FROZEN (what this pins): `ail` captures against the world the CAST
        // found, before `empower` folded in — R = 100 × 0.5 × 1 = 50, so 8 ×
        // 50 = 400 of DoT on either path.
        //   damaging  total = 100 hit (boost was still 1 when it was
        //                     measured) + 400 = 500
        //   utility   total = 0 + 400 = 400
        //
        // Two mutations, one per path, both previously ALIVE:
        //   - a damaging action re-reading the live build per entry → `ail`
        //     captures 100 → 800 of DoT → total 900.
        //   - a utility action left on `None` (the pre-review behavior, where
        //     `Sim::apply_buff` resolved the ambient build per entry) → the
        //     same 800 → total 800. That is the asymmetry this test exists
        //     for: the two paths gave different answers to the identical
        //     config, so the DoT totals are asserted EQUAL as well as
        //     individually pinned.
        //
        // The complementary half — that `duration` IS sequential across the
        // list — is pinned by
        // `apply_buff_applies_the_list_in_order_and_a_repeat_applies_twice`.
        // ------------------------------------------------------------------
        #[test]
        fn a_snapshot_capture_is_frozen_across_the_list_on_both_action_paths() {
            let plan = boosted_dot_plan();
            let build = boosted_dot_build();
            let list = || vec!["empower".into(), "ail".into()];
            let simdef = |action: ActionDef| {
                let mut actions = BTreeMap::new();
                actions.insert("caster".to_string(), action);
                let mut buffs = BTreeMap::new();
                buffs.insert("empower".to_string(), empower_buff(100.0));
                buffs.insert("ail".to_string(), snapshot_buff(100.0));
                SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs: BTreeMap::new(),
                    damage_objective: "hit".into(),
                }
            };

            let dmg_run = ev_with(
                &plan,
                &build,
                &simdef(damaging("2", 1000.0, BTreeMap::new(), list())),
                &only("caster"),
                10,
            );
            let util_run = ev_with(
                &plan,
                &build,
                &simdef(utility("2", 1000.0, list())),
                &only("caster"),
                10,
            );

            assert!(
                close(dmg_run.actions["caster"].damage, 100.0),
                "the hit is measured before `empower` folds in: got {}",
                dmg_run.actions["caster"].damage
            );
            let dmg_dot = dmg_run.total.total_damage - dmg_run.actions["caster"].damage;
            let util_dot = util_run.total.total_damage;

            assert!(
                close(dmg_dot, 400.0),
                "damaging path DoT: got {dmg_dot} — want 8s × R=50, the rate \
                 frozen before `empower` (800 would mean the capture re-read \
                 the live build after the earlier list entry)"
            );
            assert!(
                close(util_dot, 400.0),
                "utility path DoT: got {util_dot} — want the SAME 8s × R=50 \
                 (800 would mean the utility path resolved the ambient build \
                 per entry instead of freezing it, which is what it did \
                 before the P7d review)"
            );
            assert!(
                close(dmg_dot, util_dot),
                "the two action paths must agree on the captured rate for an \
                 identical `apply_buff` list: {dmg_dot} vs {util_dot}"
            );
            assert!(
                close(dmg_run.total.total_damage, 500.0),
                "damaging total: got {} — want 100 hit + 400 DoT",
                dmg_run.total.total_damage
            );
        }

        // ------------------------------------------------------------------
        // THE ONE-WORLD FIX (P8c — the phase's single deliberate behavior
        // change). Through 0.3.0 a same-list snapshot capture read a FROZEN
        // BUILD against the LIVE EFFECTIVE PHASE: contributions frozen,
        // conditions not, so reordering `["mark", "poison"]` DOUBLED the DoT
        // (800 vs 400) at identical reported uptime — pinned by this test's
        // previous incarnation,
        // `a_same_list_snapshot_capture_reads_a_frozen_build_but_a_live_phase`,
        // and flagged there as the open 0.4.0 question. P8c answers it: a
        // capture reads the cast's ONE measured world — build AND phase both
        // from the snapshot — so both orderings now capture the pre-list
        // world.
        //
        // `marked_dot_plan`, where `dot = dmg × 0.5 × boost × (1 + marked)`.
        // One `mark` buff drives BOTH axes at `+100` / `1.0`. A 2s cast on a
        // 1000s cooldown completes at t=2 of a 10s fight; both buffs last
        // 100s, so the DoT ticks [2,10] = 8s. Only the LIST ORDER differs
        // between the two runs — and it no longer matters:
        //
        //   either order: poison captures the world the cast MEASURED,
        //     before any list entry ran — boost 1, marked 0
        //     R = 100 × 0.5 × 1 × (1 + 0) = 50  →  8 × 50 = 400 DoT
        //
        // 400 is the old poison-first value: the fix collapses the pair onto
        // the ordering that already captured the pre-list world, it does not
        // invent a third number.
        //
        // What a later entry sees is now TWO axes, not three: sim STATE is
        // sequential (`duration` still reads earlier entries' live windows —
        // the 0.2/0.1 order pin in `mod effects_list` and the pandemic 0.75
        // pin in `mod expr_fields` are byte-identical, since "one world"
        // governs Plan evaluations and never sim-FIELD reads), and the
        // measured WORLD (build + phase alike) is the snapshot's.
        //
        // Mutations, both run: restoring the live-phase read sends
        // ["mark","poison"] back to 8 × (100 × 0.5 × 1 × 2) = 800; leaving
        // the build live too sends it to 8 × (100 × 0.5 × 2 × 2) = 1600.
        // ------------------------------------------------------------------
        #[test]
        fn a_same_list_snapshot_capture_reads_one_frozen_world() {
            let plan = marked_dot_plan();
            let build = boosted_dot_build();
            let simdef = |action: ActionDef| {
                let mut actions = BTreeMap::new();
                actions.insert("caster".to_string(), action);
                let mut buffs = BTreeMap::new();
                buffs.insert("mark".to_string(), mark_buff(100.0));
                buffs.insert("poison".to_string(), snapshot_buff(100.0));
                SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs: BTreeMap::new(),
                    damage_objective: "hit".into(),
                }
            };
            // DoT only: the utility path deals no hit damage, and the
            // damaging path's hit is measured before the list runs, so
            // subtracting it leaves the same quantity on both.
            let dot_of = |action: ActionDef| {
                let r = ev_with(&plan, &build, &simdef(action.clone()), &only("caster"), 10);
                let hit = r.actions["caster"].damage;
                (r.total.total_damage - hit, r.buffs["poison"].uptime)
            };
            let list = |a: &str, b: &str| vec![a.to_string(), b.to_string()];

            let (mark_first_dmg, up_a) = dot_of(damaging(
                "2",
                1000.0,
                BTreeMap::new(),
                list("mark", "poison"),
            ));
            let (mark_first_util, _) = dot_of(utility("2", 1000.0, list("mark", "poison")));
            let (poison_first_dmg, up_b) = dot_of(damaging(
                "2",
                1000.0,
                BTreeMap::new(),
                list("poison", "mark"),
            ));
            let (poison_first_util, _) = dot_of(utility("2", 1000.0, list("poison", "mark")));

            // The EQUALITY is the fix: list order no longer moves a capture.
            assert!(
                close(mark_first_dmg, poison_first_dmg),
                "one world per cast — the two orderings of one two-entry \
                 list must capture the same rate: {mark_first_dmg} vs \
                 {poison_first_dmg} (800 vs 400 is the 0.3.0 live-phase \
                 incoherence this fix removes)"
            );
            // And the LITERAL pins which world that is: the pre-list one.
            assert!(
                close(mark_first_dmg, 400.0),
                "[mark, poison]: got {mark_first_dmg} — want 8s × R=50, the \
                 capture reading the cast's measured world from BEFORE the \
                 list ran (800 would mean the phase went live again; 1600 \
                 would mean the build did too)"
            );
            assert!(
                close(poison_first_dmg, 400.0),
                "[poison, mark]: got {poison_first_dmg} — want the unchanged \
                 old poison-first value; the fix moves mark-first DOWN, it \
                 does not move this ordering at all"
            );

            // The stated design goal, still met: the two action paths agree.
            assert!(
                close(mark_first_dmg, mark_first_util),
                "damaging vs utility path disagree on [mark, poison]: \
                 {mark_first_dmg} vs {mark_first_util}"
            );
            assert!(
                close(poison_first_dmg, poison_first_util),
                "damaging vs utility path disagree on [poison, mark]: \
                 {poison_first_dmg} vs {poison_first_util}"
            );

            // And the reason this needs a pin: the integrated column a
            // reader would reach for cannot see any of it.
            assert!(
                close(up_a, up_b) && close(up_a, 0.8),
                "poison uptime is [2,10] of 10s = 0.8 in BOTH orderings — \
                 the swing is invisible there: {up_a} vs {up_b}"
            );
        }

        // ------------------------------------------------------------------
        // `ProcDef::icd` is a bare literal rather than a `NumOrExpr`, so it
        // never passed through P7b's fail-closed evaluation checks and was
        // the last unvalidated number in the sim config. Both bad values
        // failed SILENTLY, and NaN failed in the WORST direction: the ICD
        // gate is `now < icd_ready_at`, which is false for every `now` once
        // that deadline is NaN — so `icd: NaN` DELETED the internal cooldown
        // rather than tightening it, turning a gated proc into an ungated
        // one with no error anywhere. A negative icd is merely "no ICD"
        // spelled confusingly, and is rejected for the same reason
        // `cooldown`/`cost`/`gain` reject negatives.
        // ------------------------------------------------------------------
        #[test]
        fn a_non_finite_or_negative_proc_icd_is_a_compile_error() {
            let plan = scoped_plan();
            let compile_with = |icd: f64| {
                let mut actions = BTreeMap::new();
                actions.insert(
                    "strike".to_string(),
                    damaging("1", 0.0, BTreeMap::new(), Vec::new()),
                );
                let mut buffs = BTreeMap::new();
                buffs.insert("ail".to_string(), plain_buff(1.0));
                let mut procs = BTreeMap::new();
                procs.insert(
                    "gated".to_string(),
                    ProcDef {
                        extra: Default::default(),
                        rolls: None,
                        seen: None,
                        trigger: Trigger::OnCast,
                        chance: "1".into(),
                        icd,
                        apply_buff: Some("ail".into()),
                        effects: Vec::new(),
                        cast_action: None,
                        actions: None,
                    },
                );
                let simdef = SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs,
                    damage_objective: "hit".into(),
                };
                sim_compile(&plan, &simdef, &only("strike"))
            };

            for bad in [f64::NAN, f64::INFINITY, -5.0] {
                let e = compile_with(bad).unwrap_err();
                assert!(e.what.contains("gated"), "got: {}", e.what);
                assert!(e.what.contains("icd"), "got: {}", e.what);
            }
            // The boundary and a normal value both still compile.
            assert!(compile_with(0.0).is_ok());
            assert!(compile_with(2.5).is_ok());
        }

        // ------------------------------------------------------------------
        // `Trigger::OnHit` rolls once per damaging CAST BY DEFAULT, not
        // once per HIT — the DEFAULT-policy pin. Since P8e the per-hit
        // reading is spelled in config instead of being inexpressible
        // (`ProcRolls`: `rolls: "per_hit"` / `defaults.proc_rolls`,
        // pinned by its own `mod proc_rolls`); THIS pin is what keeps the
        // default meaning the 0.3.0 thing.
        //
        // The name says otherwise and nothing else in the crate said so
        // before 0.3.0, which makes it a silent modeling trap for lucky-hit
        // style procs: `Sim::complete_cast` presents this trigger with
        // exactly ONE roll per completing cast, while `hits_per_use` is read
        // separately by `Sim::eval_hits_per_use` and only ever multiplies
        // DAMAGE.
        //
        // `scoped_plan`; `strike` is a 1s cast with `hits_per_use: 5` over a
        // 10s fight → 10 casts, 50 hits. The damage pin proves the fixture
        // really does land 50 hits; the proc counts prove only 10 are ever
        // offered to the trigger.
        //
        // Both modes are asserted, because each is blind to the other's
        // plausible per-hit implementation:
        //
        //   EV, `chance: "0.2"`. The accumulator fires at most ONCE per
        //   CALL, so a per-hit reading spelled as "weight the roll by hits"
        //   is invisible at `chance: "1"` — this fixture is fractional on
        //   purpose. acc += 0.2 per cast, crossing 1.0 at casts 5 and 10:
        //     fires = 2.  Weighting the roll by `hits` gives acc += 1.0 per
        //     cast → 10. Looping the roll 5× per cast also gives 10.
        //
        //   MC, `chance: "1"`. No accumulator: one draw per roll, and a
        //   certain chance fires on every one, so the count IS the roll
        //   count and is seed-independent.
        //     fires = 10.  A per-hit loop gives 50.
        //
        // "Should it scale with `hits_per_use`?" was an open 0.4.0
        // question in ROADMAP.md; P8e answered it BY CONFIG (`ProcRolls`,
        // neither reading hardcoded). This pin keeps the DEFAULT deliberate.
        // ------------------------------------------------------------------
        #[test]
        fn on_hit_rolls_once_per_cast_not_once_per_hit() {
            let plan = scoped_plan();
            let build = scoped_build();
            let run_with = |chance: &str, mode: Mode| {
                let mut stats = BTreeMap::new();
                stats.insert("hits_per_use".to_string(), NumOrExpr::Num(5.0));
                let mut actions = BTreeMap::new();
                actions.insert("strike".to_string(), damaging("1", 0.0, stats, Vec::new()));
                let mut buffs = BTreeMap::new();
                buffs.insert("ail".to_string(), plain_buff(0.5));
                let mut procs = BTreeMap::new();
                procs.insert(
                    "per_hit".to_string(),
                    ProcDef {
                        extra: Default::default(),
                        rolls: None,
                        seen: None,
                        trigger: Trigger::OnHit,
                        chance: chance.into(),
                        icd: 0.0,
                        apply_buff: Some("ail".into()),
                        effects: Vec::new(),
                        cast_action: None,
                        actions: None,
                    },
                );
                let simdef = SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs,
                    damage_objective: "hit".into(),
                };
                let sim_plan = sim_compile(&plan, &simdef, &only("strike")).unwrap();
                run(&plan, &sim_plan, &build, &dummy(10), mode).unwrap()
            };

            let ev_run = run_with("0.2", Mode::Expected);
            assert_eq!(ev_run.actions["strike"].casts, 10);
            assert!(
                close(ev_run.actions["strike"].damage, 5000.0),
                "10 casts × hits_per_use 5 × hit 100 = 5000, so the fixture \
                 genuinely lands 50 hits: got {}",
                ev_run.actions["strike"].damage
            );
            assert_eq!(
                ev_run.proc_counts["per_hit"], 2,
                "EV at chance 0.2: one roll per CAST accumulates to 1.0 at \
                 casts 5 and 10. 10 would mean the roll had started scaling \
                 with hits_per_use"
            );

            let mc_run = run_with(
                "1",
                Mode::MonteCarlo {
                    iterations: 4,
                    seed: 7,
                },
            );
            assert_eq!(
                mc_run.proc_counts["per_hit"], 10,
                "MC at chance 1: one certain draw per CAST, seed-independent. \
                 50 would mean a draw per HIT"
            );
        }

        // ------------------------------------------------------------------
        // When two live buffs drive the SAME condition, the winner is the
        // one whose NAME sorts first. `Sim::condition_value` returns the
        // first match in `active_buff_set`, which holds BUFF INDICES, and
        // `sim::compile` assigns those in name-sorted order — so the rule is
        // alphabetical. Not "strongest", not "most recently applied", not
        // summed. Renaming a buff therefore changes the number, which is why
        // this is pinned rather than left to a private comment.
        //
        // `marked_dot_plan` (it is the plan here with a condition). Two
        // utility buffs drive `marked` at DIFFERENT values and nothing else;
        // one instant cast at t=0 opens both windows for the whole 10s
        // fight, so the tie-break is the only thing that can decide the
        // reported uptime.
        //   "a_chill" → 0.25   "z_frost" → 1.0
        //   reported `marked` uptime = 0.25 — the alphabetically FIRST
        //   buff's value, though `z_frost` is stronger AND was applied
        //   second.
        //
        // The rename control is the proof: swapping ONLY the two names, so
        // the strong one now sorts first, flips the report to 1.0 with an
        // otherwise byte-identical config.
        // ------------------------------------------------------------------
        #[test]
        fn two_buffs_driving_one_condition_resolve_by_buff_name_order() {
            let plan = marked_dot_plan();
            let build = boosted_dot_build();
            let cond = |v: f64| BuffDef {
                extra: Default::default(),
                ev_uptime: Default::default(),
                duration: NumOrExpr::Num(100.0),
                contributions: Vec::new(),
                conditions: [("marked".to_string(), v)].into_iter().collect(),
                tick_objective: None,
                bank: None,
                gather: None,
                periodic: None,
                max_stacks: 1,
                on_reapply: ReapplyPolicy::Refresh,
            };
            // The WEAK one is always applied first; only the NAMES differ
            // between the two runs.
            let uptime_with = |weak: &str, strong: &str| {
                let mut actions = BTreeMap::new();
                actions.insert(
                    "opener".to_string(),
                    utility("0", 1000.0, vec![weak.to_string(), strong.to_string()]),
                );
                let mut buffs = BTreeMap::new();
                buffs.insert(weak.to_string(), cond(0.25));
                buffs.insert(strong.to_string(), cond(1.0));
                let simdef = SimDef {
                    swings: Default::default(),
                    extra: Default::default(),
                    defaults: Default::default(),
                    resources: BTreeMap::new(),
                    actions,
                    buffs,
                    procs: BTreeMap::new(),
                    damage_objective: "hit".into(),
                };
                ev_with(&plan, &build, &simdef, &only("opener"), 10).condition_uptime["marked"]
            };

            let weak_sorts_first = uptime_with("a_chill", "z_frost");
            let strong_sorts_first = uptime_with("z_chill", "a_frost");

            assert!(
                close(weak_sorts_first, 0.25),
                "got {weak_sorts_first} — the alphabetically FIRST live buff \
                 wins, so the weaker 0.25 is reported even though the \
                 stronger 1.0 is up and was applied later (1.0 would mean \
                 strongest-wins, 1.25 summed)"
            );
            assert!(
                close(strong_sorts_first, 1.0),
                "got {strong_sorts_first} — renaming the SAME two buffs so \
                 the strong one sorts first must change the answer; that it \
                 does is the point of this pin"
            );
        }

        // ------------------------------------------------------------------
        // A buff-driven condition's REPORTED uptime is clamped to [0,1] —
        // the same clamp `Plan` applies where the value actually folds.
        //
        // `BuffDef::conditions` is not range-checked at compile time, and
        // `Sim::condition_value`'s buff branch returns the raw number (its
        // scenario branch has always clamped). Integrating the raw value
        // made the DIAGNOSTIC disagree with the math: `marked: 5.0` folds as
        // 1.0 but used to report 5 × its live fraction.
        //
        // One instant cast at t=0 opens a 5s window on a 10s fight, so the
        // condition is up for exactly half the fight:
        //   clamped (now):    1.0 × 0.5 = 0.5
        //   un-clamped (was): 5.0 × 0.5 = 2.5
        // Report-only: the value the math used is unchanged either way.
        // ------------------------------------------------------------------
        #[test]
        fn a_buff_driven_condition_uptime_is_clamped_like_the_value_that_folds() {
            let plan = marked_dot_plan();
            let build = boosted_dot_build();
            let mut actions = BTreeMap::new();
            actions.insert(
                "opener".to_string(),
                utility("0", 1000.0, vec!["over".into()]),
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "over".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(5.0),
                    contributions: Vec::new(),
                    conditions: [("marked".to_string(), 5.0)].into_iter().collect(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let r = ev_with(&plan, &build, &simdef, &only("opener"), 10);

            assert!(
                close(r.buffs["over"].uptime, 0.5),
                "the WINDOW is [0,5) of 10s either way: got {}",
                r.buffs["over"].uptime
            );
            assert!(
                close(r.condition_uptime["marked"], 0.5),
                "got {} — a condition is an uptime FRACTION, so `5.0` folds \
                 as 1.0 and must report as 1.0 × 0.5 = 0.5 (2.5 is the \
                 pre-0.3.0 un-clamped integral, a diagnostic disagreeing \
                 with the value the math used)",
                r.condition_uptime["marked"]
            );
        }

        // ------------------------------------------------------------------
        // `apply_buff` is an effect OF the action — like `gain` and `damage`,
        // and unlike the cast pipeline (cost, cooldown, further proc rolls)
        // that a proc-triggered FREE cast deliberately skips. So a free cast
        // applies it too, WITH that free cast's own overlay; anything else
        // would make the same action mean two different things depending on
        // who cast it, silently.
        //
        // `strike` (1s cast, 1000s cooldown → one cast, completing at t=1,
        // hit = 100) triggers `echo`, which free-casts `bonus`. `bonus`
        // overrides `dmg` to 300 and applies a 4s `window` that snapshots
        // `dot`. The free cast happens AT the firing proc's instant, so:
        //   bonus hit = 300 × boost 1                     = 300
        //   window captures R = 300 × 0.5 × 1 = 150 over [1,5) = 4s → 600
        //   total = 100 + 300 + 600 = 1000, uptime 4/20 = 0.2
        // `bonus` is not in the rotation at all, so the ONLY way it can cast
        // is the proc. Two mutations: a free cast that skips `apply_buff`
        // leaves uptime 0 and total 400; one that applies the buff but drops
        // the OVERLAY captures R = 50 → 200 of DoT → total 600.
        // ------------------------------------------------------------------
        #[test]
        fn a_proc_free_cast_applies_that_actions_own_apply_buff_under_its_own_overlay() {
            let plan = scoped_plan();
            let mut bonus_stats = BTreeMap::new();
            bonus_stats.insert("dmg".to_string(), NumOrExpr::Num(300.0));
            let mut actions = BTreeMap::new();
            actions.insert(
                "strike".to_string(),
                damaging("1", 1000.0, BTreeMap::new(), Vec::new()),
            );
            actions.insert(
                "bonus".to_string(),
                damaging("0", 0.0, bonus_stats, vec!["window".into()]),
            );
            let mut buffs = BTreeMap::new();
            buffs.insert("window".to_string(), snapshot_buff(4.0));
            let mut procs = BTreeMap::new();
            procs.insert(
                "echo".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "1".into(),
                    icd: 1000.0,
                    apply_buff: None,
                    effects: Vec::new(),
                    cast_action: Some("bonus".into()),
                    actions: None,
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            };

            let report = ev(&plan, &simdef, &only("strike"), 20);

            assert_eq!(report.actions["bonus"].casts, 1, "free-cast once, at t=1");
            assert!(
                close(report.buffs["window"].uptime, 0.2),
                "uptime: got {} — want the free cast's window [1,5) of 20s = \
                 0.2 (0 would mean a free cast skips `apply_buff`)",
                report.buffs["window"].uptime
            );
            assert!(
                close(report.total.total_damage, 1000.0),
                "total: got {} — want 100 (strike) + 300 (bonus, overlaid) + \
                 4s × R=150 = 1000; 600 would mean the free cast applied the \
                 buff but dropped its own overlay (R=50)",
                report.total.total_damage
            );
        }

        // ══════════════════════════════════════════════════════════════════
        // The `ProcDef::actions` trigger filter.
        //
        // Two damaging 1s-cast actions in strict alternation, forced by
        // `casts.a == casts.b` on the first rule:
        //   t=0  0 == 0 → a, completing t=1
        //   t=1  1 != 0 → b, completing t=2
        //   t=2  1 == 1 → a … and so on
        // Over 20s: `a` completes at t=1,3,…,19 (10 casts) and `b` at
        // t=2,4,…,20 (10 casts, the last landing exactly at `duration`).
        // With `chance` 1 and no icd, a proc therefore fires on every
        // completion it is allowed to consider: 20 unfiltered, 10 when
        // filtered to `["a"]`.
        // ══════════════════════════════════════════════════════════════════

        fn alternating_simdef(
            filter: Option<Vec<String>>,
            trigger: Trigger,
            chance: &str,
        ) -> SimDef {
            let mut actions = BTreeMap::new();
            for name in ["a", "b"] {
                actions.insert(
                    name.to_string(),
                    damaging("1", 0.0, BTreeMap::new(), Vec::new()),
                );
            }
            let mut buffs = BTreeMap::new();
            // Inert on purpose: the proc's only observable effect is its
            // fire COUNT, so nothing the filter does can leak into damage.
            buffs.insert("tag".to_string(), plain_buff(0.5));
            let mut procs = BTreeMap::new();
            procs.insert(
                "spark".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger,
                    chance: chance.into(),
                    icd: 0.0,
                    apply_buff: Some("tag".into()),
                    effects: Vec::new(),
                    cast_action: None,
                    actions: filter,
                },
            );
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            }
        }

        fn alternating_rotation() -> Rotation {
            Rotation {
                extra: Default::default(),
                rules: vec![
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "a".into(),
                        when: Some("casts.a == casts.b".into()),
                    },
                    Rule {
                        interrupt: None,
                        interrupt_if: None,
                        interrupt_immediate: false,
                        while_casting: false,
                        extra: Default::default(),
                        action: "b".into(),
                        when: None,
                    },
                ],
            }
        }

        #[test]
        fn a_proc_action_filter_counts_only_the_listed_actions_casts() {
            let plan = scoped_plan();
            let rotation = alternating_rotation();

            let unfiltered = ev(
                &plan,
                &alternating_simdef(None, Trigger::OnCast, "1"),
                &rotation,
                20,
            );
            let filtered = ev(
                &plan,
                &alternating_simdef(Some(vec!["a".into()]), Trigger::OnCast, "1"),
                &rotation,
                20,
            );

            // The cadence itself, pinned once: the filter must not change it.
            for (label, r) in [("unfiltered", &unfiltered), ("filtered", &filtered)] {
                assert_eq!(r.actions["a"].casts, 10, "{label}");
                assert_eq!(r.actions["b"].casts, 10, "{label}");
            }

            assert_eq!(
                unfiltered.proc_counts["spark"], 20,
                "`actions: None` is every action — 10 `a` + 10 `b`"
            );
            assert_eq!(
                filtered.proc_counts["spark"], 10,
                "`actions: [\"a\"]` considers only `a`'s 10 casts — 20 would \
                 mean the filter was accepted and ignored"
            );
        }

        // The filter is documented as applying to every trigger, since
        // every trigger is an event OF a cast. Pinned across the loop rather
        // than for `on_cast` alone: a filter wired into one arm of the trigger
        // match and not the others is exactly the shape a single-trigger
        // fixture cannot see.
        //
        // `crit_plan` with `crit_chance` 100: EV's `on_crit` weight is then
        // `Plan::crit_chance` = 1.0, so an `on_crit` proc at `chance` 1 fires
        // once per hit exactly as `on_cast`/`on_hit` do, and those
        // triggers share the one hand-worked 20/10 count. `OnNonCrit` is
        // deliberately absent from the loop (crit 100 would make it fire 0
        // times — vacuous); `the_actions_filter_applies_to_on_non_crit`
        // covers it. (`scoped_plan`
        // could not host this: with no `crit` event at all, `Plan::crit_chance`
        // fail-softs to 0.0 and an `on_crit` proc never fires under any
        // filter — the test would pass vacuously.)
        #[test]
        fn a_proc_action_filter_applies_to_every_trigger_not_just_on_cast() {
            let plan = crit_plan();
            let build = crit_build();
            let rotation = alternating_rotation();

            for trigger in [Trigger::OnCast, Trigger::OnHit, Trigger::OnCrit] {
                let unfiltered = ev_with(
                    &plan,
                    &build,
                    &alternating_simdef(None, trigger, "1"),
                    &rotation,
                    20,
                );
                let filtered = ev_with(
                    &plan,
                    &build,
                    &alternating_simdef(Some(vec!["a".into()]), trigger, "1"),
                    &rotation,
                    20,
                );
                assert_eq!(
                    unfiltered.proc_counts["spark"], 20,
                    "{trigger:?} unfiltered: every one of the 20 casts qualifies"
                );
                assert_eq!(
                    filtered.proc_counts["spark"], 10,
                    "{trigger:?} filtered to [\"a\"]: only `a`'s 10 casts — 20 \
                     would mean the filter is wired into `on_cast` alone"
                );
            }
        }

        // ------------------------------------------------------------------
        // `on_non_crit` (EV): the complement of `on_crit`. Same fixture shape
        // as `ev_on_crit_weights_by_crit_probability` (crit 0.25, one 1 s
        // damaging action, 10 s, chance 1, icd 0): weight 1 − 0.25 = 0.75 per
        // hit (exact in binary); acc crosses at hits 2,3,4,6,7,8,10 → 7
        // fires. `on_crit` on the same fixture gives 2 (0.25 × 10 = 2.5).
        // ------------------------------------------------------------------
        #[test]
        fn ev_on_non_crit_weights_by_one_minus_crit_probability() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 25.0 } }"#)
                    .unwrap();
            let count = |trigger| {
                ev_with(
                    &plan,
                    &build,
                    &alternating_simdef(None, trigger, "1"),
                    &only("a"),
                    10,
                )
                .proc_counts["spark"]
            };
            assert_eq!(count(Trigger::OnNonCrit), 7);
            assert_eq!(count(Trigger::OnCrit), 2);
        }

        // `scoped_plan()` has no "crit" event → crit_chance 0 → weight 1.0.
        #[test]
        fn ev_on_non_crit_fires_every_hit_without_a_crit_event() {
            let r = ev(
                &scoped_plan(),
                &alternating_simdef(None, Trigger::OnNonCrit, "1"),
                &only("a"),
                10,
            );
            assert_eq!(r.actions["a"].casts, 10);
            assert_eq!(r.proc_counts["spark"], 10);
        }

        // A utility cast (damage: None) presents no hit-trigger roll. The MC
        // half (iterations 1) passes vacuously until MC rolling lands.
        #[test]
        fn a_utility_cast_presents_no_on_non_crit_roll() {
            let plan = scoped_plan();
            let mut simdef = alternating_simdef(None, Trigger::OnNonCrit, "1");
            simdef
                .actions
                .insert("a".to_string(), utility("1", 0.0, Vec::new()));
            let rotation = only("a");
            let r = ev(&plan, &simdef, &rotation, 10);
            assert_eq!(r.actions["a"].casts, 10);
            assert_eq!(r.proc_counts["spark"], 0, "EV");

            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let mc = run(
                &plan,
                &sim_plan,
                &scoped_build(),
                &dummy(10),
                Mode::MonteCarlo {
                    iterations: 1,
                    seed: 3,
                },
            )
            .unwrap();
            assert_eq!(mc.actions["a"].casts, 10);
            assert_eq!(mc.proc_counts["spark"], 0, "MC");
        }

        #[test]
        fn the_actions_filter_applies_to_on_non_crit() {
            let plan = scoped_plan();
            let rotation = alternating_rotation();
            let count = |filter: Option<Vec<String>>| {
                ev(
                    &plan,
                    &alternating_simdef(filter, Trigger::OnNonCrit, "1"),
                    &rotation,
                    20,
                )
                .proc_counts["spark"]
            };
            assert_eq!(count(Some(vec!["a".into()])), 10);
            assert_eq!(count(None), 20);
        }

        // The `icd > 0` cell on the EV path. Same fixture as the weighting
        // test (crit 0.25 → +0.75 per UNGATED hit, an ICD-gated hit banks
        // nothing), `icd` 1.5 on 1 s casts: hits at t=1..10, a fire at
        // acc >= 1 starts the gate (t=2 gated at 3 → blocks t=3):
        //   t=1 .75 · t=2 1.5 fire (.5), gate to 3.5 · t=3 gated ·
        //   t=4 1.25 fire (.25), gate to 5.5 · t=5 gated ·
        //   t=6 1.0 fire (0), gate to 7.5 · t=7 gated ·
        //   t=8 .75 · t=9 1.5 fire (.5), gate to 10.5 · t=10 gated → 4.
        // Contrast: icd 0 gives 7 (the weighting test).
        #[test]
        fn ev_on_non_crit_respects_the_icd() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 25.0 } }"#)
                    .unwrap();
            let mut simdef = alternating_simdef(None, Trigger::OnNonCrit, "1");
            simdef.procs.get_mut("spark").unwrap().icd = 1.5;
            let r = ev_with(&plan, &build, &simdef, &only("a"), 10);
            assert_eq!(r.proc_counts["spark"], 4);
        }

        /// `crit_proc` (`on_crit`) + `non_crit_proc` (`on_non_crit`), both
        /// chance 1, icd 0, over `alternating_simdef`'s actions.
        fn crit_pair_simdef() -> SimDef {
            let mut simdef = alternating_simdef(None, Trigger::OnCrit, "1");
            let mut crit = simdef.procs.remove("spark").unwrap();
            let mut non_crit = crit.clone();
            crit.trigger = Trigger::OnCrit;
            non_crit.trigger = Trigger::OnNonCrit;
            simdef.procs.insert("crit_proc".into(), crit);
            simdef.procs.insert("non_crit_proc".into(), non_crit);
            simdef
        }

        fn mc_once(plan: &Plan, build: &BuildState, simdef: &SimDef, seed: u64) -> SimReport {
            let sim_plan = sim_compile(plan, simdef, &only("a")).unwrap();
            run(
                plan,
                &sim_plan,
                build,
                &dummy(10),
                Mode::MonteCarlo {
                    iterations: 1,
                    seed,
                },
            )
            .unwrap()
        }

        // `on_non_crit` (MC): rolled from the SAME sampled crit bit as
        // `on_crit`, so with chance 1 / icd 0 exactly one of the pair fires
        // per cast. `iterations: 1` makes `proc_counts` exact counts. Seed
        // 42 is kept only if both branches occur (asserted below).
        #[test]
        fn mc_on_crit_and_on_non_crit_are_exact_complements_per_cast() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 25.0 } }"#)
                    .unwrap();
            let mc = mc_once(&plan, &build, &crit_pair_simdef(), 42);
            assert_eq!(mc.actions["a"].casts, 10);
            assert_eq!(
                mc.proc_counts["crit_proc"] + mc.proc_counts["non_crit_proc"],
                10
            );
            assert!(
                mc.proc_counts["non_crit_proc"] > 0 && mc.proc_counts["crit_proc"] > 0,
                "seed 42 must exercise both branches — pick another seed if not"
            );
        }

        // `scoped_plan()` has no crit event → no cast ever crits → every
        // hit is a non-crit.
        #[test]
        fn mc_on_non_crit_fires_every_hit_without_a_crit_event() {
            let plan = scoped_plan();
            let simdef = alternating_simdef(None, Trigger::OnNonCrit, "1");
            let mc = mc_once(&plan, &scoped_build(), &simdef, 42);
            assert_eq!(mc.actions["a"].casts, 10);
            assert_eq!(mc.proc_counts["spark"], 10);
        }

        // `per_hit` on_non_crit: one shared crit mask per cast (per-hit
        // sampling is slice 3), so MC fires are whole multiples of the 5
        // hits; EV is 10 casts × 5 hits × 0.75 = 37.5 → 37 fires.
        #[test]
        fn per_hit_on_non_crit_shares_the_cast_mask_in_mc() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 25.0 } }"#)
                    .unwrap();
            let mut simdef = alternating_simdef(None, Trigger::OnNonCrit, "1");
            let mut stats = BTreeMap::new();
            stats.insert("hits_per_use".to_string(), NumOrExpr::Num(5.0));
            simdef
                .actions
                .insert("a".to_string(), damaging("1", 0.0, stats, Vec::new()));
            simdef.procs.get_mut("spark").unwrap().rolls = Some(ProcRolls::PerHit);
            // Companion in the SAME run: same trigger, chance 1, icd 0, but
            // one roll per cast. Both see the same masks, so per-hit fires
            // are exactly 5x the per-cast fires.
            let mut companion = simdef.procs["spark"].clone();
            companion.rolls = Some(ProcRolls::PerCast);
            simdef.procs.insert("spark_cast".into(), companion);
            let mc = mc_once(&plan, &build, &simdef, 42);
            assert_eq!(mc.actions["a"].casts, 10);
            assert_eq!(mc.proc_counts["spark"] % 5, 0);
            assert!(
                mc.proc_counts["spark_cast"] > 0,
                "a zero count is a vacuous multiple of 5"
            );
            assert_eq!(
                mc.proc_counts["spark"],
                5 * mc.proc_counts["spark_cast"],
                "per-hit rolls share the cast's crit mask: 5 hits per qualifying cast"
            );
            let ev = ev_with(&plan, &build, &simdef, &only("a"), 10);
            assert_eq!(ev.proc_counts["spark"], 37);
        }

        // `icd` on the MC path. `scoped_plan` has no crit event, so every hit
        // is a non-crit (deterministic). 1 s casts over 10 s: hits t=1..10; a
        // fire at t arms the gate to t+1.5, so t+1 is gated and t+2 fires:
        // fires at 1, 3, 5, 7, 9 → 5. Contrast: icd 0 → 10.
        #[test]
        fn mc_on_non_crit_respects_the_icd() {
            let plan = scoped_plan();
            let mut simdef = alternating_simdef(None, Trigger::OnNonCrit, "1");
            let free = mc_once(&plan, &scoped_build(), &simdef, 42);
            assert_eq!(free.proc_counts["spark"], 10, "contrast: icd 0");
            simdef.procs.get_mut("spark").unwrap().icd = 1.5;
            let gated = mc_once(&plan, &scoped_build(), &simdef, 42);
            assert_eq!(gated.proc_counts["spark"], 5);
        }

        // MC twin of `the_actions_filter_applies_to_on_non_crit`.
        #[test]
        fn mc_the_actions_filter_applies_to_on_non_crit() {
            let plan = scoped_plan();
            let rotation = alternating_rotation();
            let count = |filter: Option<Vec<String>>| {
                let simdef = alternating_simdef(filter, Trigger::OnNonCrit, "1");
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                run(
                    &plan,
                    &sim_plan,
                    &scoped_build(),
                    &dummy(20),
                    Mode::MonteCarlo {
                        iterations: 1,
                        seed: 3,
                    },
                )
                .unwrap()
                .proc_counts["spark"]
            };
            assert_eq!(count(None), 20);
            assert_eq!(count(Some(vec!["a".into()])), 10);
        }

        // A cast the filter excludes banks NOTHING in the EV accumulator —
        // exactly like an ICD-gated roll, and for the same reason: it is not
        // this proc's event, so its probability mass is not this proc's to
        // carry.
        //
        // Invisible at `chance` 1 (where every qualifying roll fires on the
        // spot and banking cannot change a count), so this fixture runs the
        // same alternation at `chance` 0.5 with no icd:
        //   unfiltered  20 rolls × 0.5 → the accumulator crosses 1.0 on every
        //               second roll → 10 fires
        //   filtered    10 rolls × 0.5 → 5 fires
        // A filter that gated only the FIRE while still accumulating would
        // bank all 20 rolls' worth of mass and fire far more than 5.
        #[test]
        fn a_cast_the_filter_excludes_banks_no_ev_accumulator_mass() {
            let plan = scoped_plan();
            let rotation = alternating_rotation();

            let unfiltered = ev(
                &plan,
                &alternating_simdef(None, Trigger::OnCast, "0.5"),
                &rotation,
                20,
            );
            let filtered = ev(
                &plan,
                &alternating_simdef(Some(vec!["a".into()]), Trigger::OnCast, "0.5"),
                &rotation,
                20,
            );

            assert_eq!(
                unfiltered.proc_counts["spark"], 10,
                "20 qualifying rolls × 0.5 = 10 crossings"
            );
            assert_eq!(
                filtered.proc_counts["spark"], 5,
                "only `a`'s 10 rolls × 0.5 = 5 crossings — anything above 5 \
                 means the excluded casts' mass was banked rather than \
                 discarded"
            );
        }

        // A filter that EXCLUDES nothing must be a no-op, and a filtered-out
        // cast must be skipped BEFORE the roll rather than rolled and
        // discarded. In `Mode::MonteCarlo` those two claims are one
        // observation: proc rolls and damage samples draw from the SAME
        // per-iteration `Pcg32`, so a roll that happens at all shifts every
        // later draw.
        //
        // The buff is inert, so the only way the filter can move
        // `total_damage` is through the RNG stream:
        //   listing both actions  → the same rolls as `None` → IDENTICAL
        //   listing only `a`      → 10 rolls instead of 20 → the stream
        //                           shifts → DIFFERENT
        // A filter implemented as "roll, then discard" would draw 20 times in
        // all three runs and make the third comparison identical too.
        #[test]
        fn a_proc_action_filter_consumes_no_monte_carlo_draw_for_a_cast_it_excludes() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 50.0 } }"#)
                    .unwrap();
            let rotation = alternating_rotation();
            let mc = |filter: Option<Vec<String>>| {
                let simdef = alternating_simdef(filter, Trigger::OnCast, "1");
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                run(
                    &plan,
                    &sim_plan,
                    &build,
                    &dummy(20),
                    Mode::MonteCarlo {
                        iterations: 8,
                        seed: 11,
                    },
                )
                .unwrap()
            };

            let none = mc(None);
            let both = mc(Some(vec!["a".into(), "b".into()]));
            let only_a = mc(Some(vec!["a".into()]));

            assert_eq!(
                none.total.total_damage, both.total.total_damage,
                "a filter that excludes nothing must be a no-op, RNG stream \
                 included"
            );
            assert_eq!(none.proc_counts["spark"], 20);
            assert_eq!(both.proc_counts["spark"], 20);
            assert_eq!(only_a.proc_counts["spark"], 10);
            assert_ne!(
                none.total.total_damage, only_a.total.total_damage,
                "excluding `b` must remove 10 RNG draws and shift the stream \
                 — equality here would mean the filter rolls and discards"
            );
        }
    }

    // ==================================================================
    // P8b — the ORDERED effects list on procs: list order is execution
    // order, sim state is sequential between entries, and repeats apply
    // that many times. (The action-side list is the P7d `apply_buff`
    // machinery under a new field name — its order/repeat/freeze pins in
    // `mod action_scoped` all still run — so what needs NEW pins here is
    // the PROC side, where a list, and a `cast_action` mid-list, are
    // genuinely new.)
    // ==================================================================
    mod effects_list {
        use super::*;
        use crate::simdef::EffectDef;

        /// `hit = dmg` and nothing else — DoT-free, crit-free; the pins
        /// below are all uptime/stack shaped.
        fn flat_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "pipeline": [ { "name": "hit", "expr": "dmg" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        fn flat_build() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
        }

        fn dummy(seconds: u32) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
            ))
            .unwrap()
        }

        /// A 1s-cast damaging `filler` (the rotation's only rule, so hit N
        /// completes at t=N), a zero-damage utility `ping` that only the
        /// proc can cast, and one proc slot firing ONCE at t=1 (`chance`
        /// `"time == 1"`, on_cast — rolled at cast COMPLETE, so it sees
        /// exactly one instant where `time == 1`) whose `effects` list the
        /// test supplies. `timed`'s duration reads `casts.ping` LIVE at
        /// application — the probe for whether a `cast_action` earlier in
        /// the same list already landed.
        fn one_shot_simdef(effects: Vec<EffectDef>) -> SimDef {
            let mut actions = BTreeMap::new();
            actions.insert(
                "filler".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: Some(ActionDamage {
                        extra: Default::default(),
                        stats: BTreeMap::new(),
                    }),
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            actions.insert(
                "ping".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "timed".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Expr("1 + casts.ping".into()),
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                },
            );
            let mut procs = BTreeMap::new();
            procs.insert(
                "echo".to_string(),
                ProcDef {
                    extra: Default::default(),
                    rolls: None,
                    seen: None,
                    trigger: Trigger::OnCast,
                    chance: "time == 1".into(),
                    icd: 0.0,
                    apply_buff: None,
                    effects,
                    cast_action: None,
                    actions: None,
                },
            );
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs,
                damage_objective: "hit".into(),
            }
        }

        fn run_mode(simdef: &SimDef, mode: Mode) -> SimReport {
            let plan = flat_plan();
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "filler".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, simdef, &rotation).unwrap();
            run(&plan, &sim_plan, &flat_build(), &dummy(10), mode).unwrap()
        }

        fn run_ev(simdef: &SimDef) -> SimReport {
            run_mode(simdef, Mode::Expected)
        }

        // --------------------------------------------------------------
        // THE ORDER PIN. One proc fire at t=1, effects
        // `[cast_action ping, apply_buff timed]`, `timed.duration =
        // "1 + casts.ping"`, 10s fight. Hand-worked:
        //
        //   cast-first:  free-cast `ping` lands FIRST → casts.ping = 1
        //                → `timed` applies with duration 1 + 1 = 2
        //                → window [1,3) → uptime 2/10 = 0.2
        //   reversed:    `timed` applies FIRST, casts.ping still 0
        //                → duration 1 + 0 = 1 → window [1,2)
        //                → uptime 1/10 = 0.1
        //
        // The REORDER IS THE MUTATION: reversing the executor's effect
        // loop turns 0.2 into 0.1 and vice versa — nothing else in the
        // report moves (`ping` casts once either way).
        // --------------------------------------------------------------
        #[test]
        fn proc_effects_execute_in_list_order_and_a_later_entry_sees_an_earlier_cast() {
            let cast_first = run_ev(&one_shot_simdef(vec![
                EffectDef::CastAction("ping".into()),
                EffectDef::ApplyBuff("timed".into()),
            ]));
            assert_eq!(cast_first.proc_counts["echo"], 1, "one fire, at t=1");
            assert_eq!(cast_first.actions["ping"].casts, 1);
            assert!(
                close(cast_first.buffs["timed"].uptime, 0.2),
                "cast-first: got {} — want 0.2 (duration 1 + casts.ping = 2 \
                 over 10s; 0.1 would mean the apply ran before the free cast)",
                cast_first.buffs["timed"].uptime
            );

            let buff_first = run_ev(&one_shot_simdef(vec![
                EffectDef::ApplyBuff("timed".into()),
                EffectDef::CastAction("ping".into()),
            ]));
            assert_eq!(buff_first.proc_counts["echo"], 1);
            assert_eq!(buff_first.actions["ping"].casts, 1);
            assert!(
                close(buff_first.buffs["timed"].uptime, 0.1),
                "buff-first: got {} — want 0.1 (casts.ping is still 0 when \
                 `timed` applies; 0.2 would mean the list order was ignored)",
                buff_first.buffs["timed"].uptime
            );
        }

        // --------------------------------------------------------------
        // The SAME multi-entry lists under `Mode::MonteCarlo` — the
        // anti-drift pin for `run_proc_effects` being the ONE shared
        // execution path of both modes. Without this test, forking the
        // MC fire site to run only `effects.first()` left the ENTIRE
        // workspace green (P8b review probe): every pre-existing MC
        // fixture carries a one-entry sugar list, and the EV order pin
        // above never touches the MC path.
        //
        // Deterministic despite the RNG, so the EV hand-working carries
        // over exactly: `chance` is `"time == 1"`, so the Bernoulli draw
        // compares against 1.0 at t=1 (every roll in [0,1) fires) and
        // against 0.0 everywhere else (no roll fires) — the fire pattern
        // is seed-independent — and `flat_plan` has no events to sample,
        // so every iteration is the identical timeline. Pins are the EV
        // test's, re-asserted per order: cast-first 0.2 / reversed 0.1,
        // one `ping` cast each. Under a first-effect-only fork BOTH
        // halves go red: cast-first never applies `timed` (uptime 0.0),
        // reversed never free-casts `ping` (casts 0).
        // --------------------------------------------------------------
        #[test]
        fn mc_mode_executes_the_whole_effects_list_in_order() {
            let mc = Mode::MonteCarlo {
                iterations: 3,
                seed: 7,
            };
            let cast_first = run_mode(
                &one_shot_simdef(vec![
                    EffectDef::CastAction("ping".into()),
                    EffectDef::ApplyBuff("timed".into()),
                ]),
                mc,
            );
            assert_eq!(cast_first.proc_counts["echo"], 1, "one fire, at t=1");
            assert_eq!(
                cast_first.actions["ping"].casts, 1,
                "the cast_action entry must run under MC"
            );
            assert!(
                close(cast_first.buffs["timed"].uptime, 0.2),
                "MC cast-first: got {} — want the EV pin 0.2 (0.0 would mean \
                 MC ran only the FIRST effect; 0.1 that it ignored order)",
                cast_first.buffs["timed"].uptime
            );

            let buff_first = run_mode(
                &one_shot_simdef(vec![
                    EffectDef::ApplyBuff("timed".into()),
                    EffectDef::CastAction("ping".into()),
                ]),
                mc,
            );
            assert_eq!(buff_first.proc_counts["echo"], 1);
            assert_eq!(
                buff_first.actions["ping"].casts, 1,
                "the SECOND entry must run under MC — 0 means the list was \
                 truncated after the first effect"
            );
            assert!(
                close(buff_first.buffs["timed"].uptime, 0.1),
                "MC buff-first: got {} — want the EV pin 0.1",
                buff_first.buffs["timed"].uptime
            );
        }

        // --------------------------------------------------------------
        // Two DISTINCT `apply_buff` entries: both land, from the one
        // fire. `timed` (duration "1 + casts.ping" = 1, no ping in this
        // list) → [1,2) → 0.1; `steady` (duration 3) → [1,4) → 0.3.
        // --------------------------------------------------------------
        #[test]
        fn two_distinct_apply_buff_entries_both_apply() {
            let mut simdef = one_shot_simdef(vec![
                EffectDef::ApplyBuff("timed".into()),
                EffectDef::ApplyBuff("steady".into()),
            ]);
            simdef.buffs.insert(
                "steady".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(3.0),
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                },
            );
            let report = run_ev(&simdef);
            assert!(
                close(report.buffs["timed"].uptime, 0.1),
                "timed: got {}",
                report.buffs["timed"].uptime
            );
            assert!(
                close(report.buffs["steady"].uptime, 0.3),
                "steady: got {} — 0.0 would mean only the first entry ran",
                report.buffs["steady"].uptime
            );
        }

        // --------------------------------------------------------------
        // A REPEATED entry applies twice (the P7d list precedent, now on
        // the proc side). `stack` is add_independent/unbounded, duration
        // 2: one fire at t=1 applying it twice → 2 instances over [1,3) →
        // uptime 2/10 = 0.2, avg_stacks 2 × 2 / 10 = 0.4. DEDUP is the
        // mutation: one instance → avg_stacks 0.2.
        // --------------------------------------------------------------
        #[test]
        fn a_repeated_apply_buff_entry_applies_twice() {
            let mut simdef = one_shot_simdef(vec![
                EffectDef::ApplyBuff("stack".into()),
                EffectDef::ApplyBuff("stack".into()),
            ]);
            simdef.buffs.insert(
                "stack".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    duration: NumOrExpr::Num(2.0),
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: None,
                    bank: None,
                    gather: None,
                    periodic: None,
                    max_stacks: 0,
                    on_reapply: ReapplyPolicy::AddIndependent,
                },
            );
            let report = run_ev(&simdef);
            assert!(
                close(report.buffs["stack"].uptime, 0.2),
                "stack uptime: got {}",
                report.buffs["stack"].uptime
            );
            assert!(
                close(report.buffs["stack"].avg_stacks, 0.4),
                "stack avg_stacks: got {} — want 2 instances × 2s / 10 = 0.4 \
                 (0.2 would mean the repeated entry was deduped)",
                report.buffs["stack"].avg_stacks
            );
        }
    }

    // ==================================================================
    // P8c — WorldSnapshot measurement: `defaults.measure` /
    // `ActionDef::measure` pick the instant a cast's world is captured
    // at (`cast_complete`, the 0.3.0 default, or `cast_start`), and
    // every `Plan` evaluation in that cast's completion transaction
    // reads the ONE captured world. The scope boundary — sim-FIELD
    // expressions (`duration`/`cost`/`gain`) keep their live P7b
    // instants — is pinned by `mod expr_fields` staying byte-identical,
    // and the one-world fix itself is re-pinned in `mod action_scoped`'s
    // `a_same_list_snapshot_capture_reads_one_frozen_world`.
    // ==================================================================
    mod measurement {
        use super::*;
        use crate::scenario::Scenario;

        fn dummy(seconds: u32) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
            ))
            .unwrap()
        }

        /// Parse-and-run helper: every fixture in this module is written
        /// as the JSON a config author would write, since the knob under
        /// test IS config surface.
        fn ev_json(
            plan: &Plan,
            build: &BuildState,
            simdef_json: &str,
            rotation_json: &str,
            seconds: u32,
        ) -> SimReport {
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation = serde_json::from_str(rotation_json).unwrap();
            let sim_plan = sim_compile(plan, &simdef, &rotation).unwrap();
            run(plan, &sim_plan, build, &dummy(seconds), Mode::Expected).unwrap()
        }

        // --------------------------------------------------------------
        // The instant itself, isolated through the sim clock: `beam` is
        // a 1s cast whose overlay sets `dmg = 10 * time`, cast
        // back-to-back over a 5s fight — starts t=0..4, completions
        // t=1..5 (the horizon drains the last one).
        //
        //   cast_complete (default):  10 × (1+2+3+4+5) = 150
        //   cast_start:               10 × (0+1+2+3+4) = 100
        //
        // The explicit `cast_complete` spelling is asserted equal to the
        // omitted-block run — the default × override discipline's
        // identity cell. The mutation is capturing at the other instant:
        // the two literals swap.
        // --------------------------------------------------------------
        #[test]
        fn the_measured_instant_moves_a_time_reading_overlay_stat() {
            let plan = minimal_plan();
            let build = minimal_build();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{ "beam": {{ "cast_time": "1",
                             "damage": {{ "stats": {{ "dmg": "10 * time" }} }} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "beam" } ] }"#;

            let omitted = ev_json(&plan, &build, &with_defaults(""), rot, 5);
            assert_eq!(omitted.actions["beam"].casts, 5);
            assert!(
                close(omitted.total.total_damage, 150.0),
                "default (cast_complete): got {} — want 10×(1+2+3+4+5)",
                omitted.total.total_damage
            );

            let explicit = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "measure": "cast_complete" },"#),
                rot,
                5,
            );
            assert!(
                close(explicit.total.total_damage, omitted.total.total_damage),
                "an explicit cast_complete must be the omitted default: {} vs {}",
                explicit.total.total_damage,
                omitted.total.total_damage
            );

            let at_start = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "measure": "cast_start" },"#),
                rot,
                5,
            );
            assert_eq!(
                at_start.actions["beam"].casts, 5,
                "the cadence is untouched"
            );
            assert!(
                close(at_start.total.total_damage, 100.0),
                "cast_start: got {} — want 10×(0+1+2+3+4), each cast measured \
                 at the instant it BEGAN",
                at_start.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // The per-action override, both instants live in ONE run.
        // `early` overrides to cast_start; `late` says nothing and gets
        // the (omitted) default. Both are 1s casts on a 4s cooldown over
        // a 5s fight, rules [early, late]:
        //   t=0 early begins (cd→4), completes t=1
        //   t=1 late  begins (cd→5), completes t=2
        //   t=2 both on cooldown → Wake at 4
        //   t=4 early begins, completes t=5 (horizon, drained)
        // With `dmg = 10 * time`:
        //   early (cast_start):    10 × (0 + 4) = 40
        //   late  (cast_complete): 10 × 2       = 20
        // Mutations: resolving the override backwards gives early 60
        // (its completions 1+5); applying it globally gives late 10.
        // --------------------------------------------------------------
        #[test]
        fn a_per_action_measure_override_coexists_with_the_default() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef = r#"{
              "actions": {
                "early": { "cast_time": "1", "cooldown": 4.0,
                           "measure": "cast_start",
                           "damage": { "stats": { "dmg": "10 * time" } } },
                "late":  { "cast_time": "1", "cooldown": 4.0,
                           "damage": { "stats": { "dmg": "10 * time" } } }
              },
              "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "early" }, { "action": "late" } ] }"#;
            let report = ev_json(&plan, &build, simdef, rot, 5);
            assert_eq!(report.actions["early"].casts, 2);
            assert_eq!(report.actions["late"].casts, 1);
            assert!(
                close(report.actions["early"].damage, 40.0),
                "early (cast_start): got {} — want 10×(0+4)",
                report.actions["early"].damage
            );
            assert!(
                close(report.actions["late"].damage, 20.0),
                "late (default): got {} — want 10×2, measured at completion",
                report.actions["late"].damage
            );
        }

        // --------------------------------------------------------------
        // The OTHER override direction (P8f audit closure): a NON-default
        // `defaults` block (`cast_start`) with one action overriding BACK
        // to `cast_complete`. The layout above, roles swapped — `early`
        // now names nothing and must INHERIT the block; `late` overrides.
        // Same cadence, same hand-work:
        //   early (block's cast_start):      10 × (0 + 4) = 40
        //   late  (override cast_complete):  10 × 2       = 20
        // Mutations: an override IGNORED under a non-default block gives
        // late 10 (measured at its start, t=1); a block that never
        // reaches un-overridden actions gives early 60 (completions
        // 1+5). Together with the
        // sibling above, both resolution directions are discriminated —
        // the `proc_rolls` knob pins its two directions in ONE test
        // (`the_per_proc_override_wins_over_the_defaults_block_in_both_directions`);
        // these two are that pair for `measure`.
        // --------------------------------------------------------------
        #[test]
        fn a_per_action_override_wins_over_a_non_default_defaults_block() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef = r#"{
              "defaults": { "measure": "cast_start" },
              "actions": {
                "early": { "cast_time": "1", "cooldown": 4.0,
                           "damage": { "stats": { "dmg": "10 * time" } } },
                "late":  { "cast_time": "1", "cooldown": 4.0,
                           "measure": "cast_complete",
                           "damage": { "stats": { "dmg": "10 * time" } } }
              },
              "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "early" }, { "action": "late" } ] }"#;
            let report = ev_json(&plan, &build, simdef, rot, 5);
            assert_eq!(report.actions["early"].casts, 2);
            assert_eq!(report.actions["late"].casts, 1);
            assert!(
                close(report.actions["early"].damage, 40.0),
                "early (inherits the block's cast_start): got {} — want \
                 10×(0+4) (60 would mean the non-default block never \
                 reached an un-overridden action)",
                report.actions["early"].damage
            );
            assert!(
                close(report.actions["late"].damage, 20.0),
                "late (overrides back to cast_complete): got {} — want \
                 10×2 (10 would mean the block silenced the override)",
                report.actions["late"].damage
            );
        }

        // --------------------------------------------------------------
        // The snapshot-tick capture reads the MEASURED world under BOTH
        // measures (P8f review fix — the last doc-claimed snapshot
        // consumer with only one cell pinned: [`Measure`]'s rustdoc
        // promises the snapshot feeds "the tick capture of every
        // ApplyBuff entry", and every other tick-capture pin runs under
        // the default measure only).
        //
        // One cast isolates the cell: `beam` (1s cast, cooldown 1000 —
        // exactly one cast in a 5s fight) sets `rate = 100 * (1 + time)`
        // in its overlay and applies `burn`, a duration-3 SNAPSHOT tick
        // of the `dot = rate` objective. The buff is APPLIED at the
        // completion (t=1) under either measure — only the world its
        // capture reads moves:
        //   cast_complete (default): capture at t=1 → rate 200
        //     → DoT = 200 × [1,4) = 600
        //   cast_start:              capture at t=0 → rate 100
        //     → DoT = 100 × [1,4) = 300
        // The build's own `rate` is 0 and `hit = dmg` is 0, so the total
        // IS the DoT and a capture that missed the overlay reads 0 —
        // three-way discrimination: 600 = completion world, 300 = start
        // world, 0 = no overlay. The mutation is capturing from the LIVE
        // world at application instead of the snapshot: both cells then
        // read 600 and the cast_start literal goes red.
        // --------------------------------------------------------------
        #[test]
        fn a_snapshot_tick_capture_reads_the_cast_start_world_under_cast_start() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "rate"],
                     "pipeline": [ { "name": "hit", "expr": "dmg" },
                                   { "name": "dot", "expr": "rate" } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 0.0, "rate": 0.0 } }"#).unwrap();
            let dot_total = |measure_line: &str| {
                let simdef: SimDef = serde_json::from_str(&format!(
                    r#"{{ "actions": {{
                           "beam": {{ "cast_time": "1", "cooldown": 1000.0,
                                      {measure_line}
                                      "damage": {{ "stats": {{ "rate": "100 * (1 + time)" }} }},
                                      "apply_buff": ["burn"] }} }},
                         "buffs": {{ "burn": {{ "duration": 3.0,
                                     "tick_objective": {{ "objective": "dot",
                                                          "snapshot": true }} }} }},
                         "damage_objective": "hit" }}"#
                ))
                .unwrap();
                let rotation: Rotation =
                    serde_json::from_str(r#"{ "rules": [ { "action": "beam" } ] }"#).unwrap();
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                let report = run(&plan, &sim_plan, &build, &dummy(5), Mode::Expected).unwrap();
                assert_eq!(
                    report.actions["beam"].casts, 1,
                    "one cast isolates the cell"
                );
                report.total.total_damage
            };

            let at_complete = dot_total("");
            let at_start = dot_total(r#""measure": "cast_start","#);
            assert!(
                close(at_complete, 600.0),
                "default: got {at_complete} — want the t=1 world's rate 200 \
                 × 3s (0 would mean the capture missed the overlay)",
            );
            assert!(
                close(at_start, 300.0),
                "cast_start: got {at_start} — want the t=0 world's rate 100 \
                 × 3s (600 would mean the capture read the live/completion \
                 world instead of the cast's measured snapshot)",
            );
        }

        // --------------------------------------------------------------
        // Positioned-error labels tell the truth under `cast_start`
        // (P8f review fix). The overlay/`hits_per_use` error contexts
        // used to hardcode "at cast complete (t={now})" — under
        // `measure: "cast_start"` a NaN stat at t=0 therefore errored
        // "at cast complete (t=0)" where t=0 IS the cast start:
        // self-contradictory. The label is now the capture position.
        // The default-path wording keeps its own long-standing pins
        // (`non_finite_expr_damage_stat_fails_closed_at_cast_complete`);
        // this is the cast_start-path twin, on both error sites.
        // --------------------------------------------------------------
        #[test]
        fn measured_value_errors_name_the_cast_start_instant_under_cast_start() {
            let plan = minimal_plan();
            let build = minimal_build();
            let err_with = |damage: &str| {
                let simdef: SimDef = serde_json::from_str(&format!(
                    r#"{{ "actions": {{
                           "beam": {{ "cast_time": "1", "cooldown": 0.0,
                                      "measure": "cast_start",
                                      "damage": {{ "stats": {damage} }} }} }},
                         "damage_objective": "hit" }}"#
                ))
                .unwrap();
                let rotation: Rotation =
                    serde_json::from_str(r#"{ "rules": [ { "action": "beam" } ] }"#).unwrap();
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                run(&plan, &sim_plan, &build, &dummy(5), Mode::Expected).unwrap_err()
            };

            let e = err_with(r#"{ "dmg": "0 / 0" }"#);
            assert!(
                e.what
                    .contains("action `beam` damage.stats `dmg` at cast start (t=0)"),
                "the overlay error must name the instant the value was \
                 evaluated at — got: {}",
                e.what
            );
            assert!(e.what.contains("NaN"), "got: {}", e.what);

            let e = err_with(r#"{ "hits_per_use": "0 / 0" }"#);
            assert!(
                e.what
                    .contains("action `beam` damage.stats `hits_per_use` at cast start (t=0)"),
                "the hits_per_use error must name the same instant — got: {}",
                e.what
            );

            // The third measured-value error site: `proc_roll_count`'s
            // fractional-hits rejection surfaces at the ROLL (the
            // completion, t=1) but the value was MEASURED at cast start
            // (t=0) — the stamp must name the measurement. Only under
            // `cast_start` do the two instants differ, which is exactly
            // why the default-path pin
            // (`a_fractional_hits_per_use_fails_closed_under_per_hit_only`)
            // could never catch a roll-instant stamp.
            let simdef: SimDef = serde_json::from_str(
                r#"{ "actions": {
                       "beam": { "cast_time": "1", "cooldown": 0.0,
                                 "measure": "cast_start",
                                 "damage": { "stats": { "hits_per_use": 2.5 } } } },
                     "buffs": { "glow": { "duration": 0.5 } },
                     "procs": { "spark": { "trigger": "on_hit", "chance": "1",
                                            "icd": 0.0, "rolls": "per_hit",
                                            "apply_buff": "glow" } },
                     "damage_objective": "hit" }"#,
            )
            .unwrap();
            let rotation: Rotation =
                serde_json::from_str(r#"{ "rules": [ { "action": "beam" } ] }"#).unwrap();
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let e = run(&plan, &sim_plan, &build, &dummy(5), Mode::Expected).unwrap_err();
            assert!(
                e.what
                    .contains("measured hits_per_use 2.5 at t=0 — per-hit rolling"),
                "the stamp must be the MEASURED instant (t=0), not the roll \
                 instant (t=1) — got: {}",
                e.what
            );
        }

        // --------------------------------------------------------------
        // `casts.<self>` at the two instants. Under the default the
        // overlay evaluates AFTER the completing cast is counted (P7b:
        // counts from 1, never 0); under cast_start the in-flight cast
        // has not been counted yet. `pulse` is a 1s cast over 3s, `dmg =
        // 100 * casts.pulse`:
        //   cast_complete: 100 × (1+2+3) = 600
        //   cast_start:    100 × (0+1+2) = 300
        // --------------------------------------------------------------
        #[test]
        fn casts_self_excludes_the_in_flight_cast_under_cast_start() {
            let plan = minimal_plan();
            let build = minimal_build();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{ "pulse": {{ "cast_time": "1",
                             "damage": {{ "stats": {{ "dmg": "100 * casts.pulse" }} }} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "pulse" } ] }"#;
            let complete = ev_json(&plan, &build, &with_defaults(""), rot, 3);
            assert!(
                close(complete.total.total_damage, 600.0),
                "default: got {} — want 100×(1+2+3), the completing cast \
                 included (the documented P7b reading)",
                complete.total.total_damage
            );
            let start = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "measure": "cast_start" },"#),
                rot,
                3,
            );
            assert!(
                close(start.total.total_damage, 300.0),
                "cast_start: got {} — want 100×(0+1+2), the in-flight cast \
                 NOT yet counted",
                start.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // The free-cast boundary: a proc-fired `cast_action` free cast
        // inside a measured cast's transaction measures at ITS OWN
        // instant, live — never the outer cast's snapshot.
        //
        // `hit = dmg * boost` (product bucket). `striker` is a one-shot
        // 1s cast measured at CAST START (t=0 — nothing live, boost 1).
        // Its completion transaction at t=1 rolls `gift`, whose effects
        // list first applies `empower` (+100 to `boost` → ×2) and THEN
        // free-casts `comet`:
        //   striker = 100 × 1 = 100   (its own snapshot, from t=0)
        //   comet   = 100 × 2 = 200   (live ambient at the fire, WITH
        //                              empower — sequential proc effects,
        //                              the P8b rule)
        // Mutation: freezing the free cast to the OUTER cast's snapshot
        // reads boost 1 → comet 100.
        // --------------------------------------------------------------
        #[test]
        fn a_free_cast_measures_live_ambient_not_the_outer_casts_snapshot() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "buckets": { "boost": { "fold": "product" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * boost" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let simdef = r#"{
              "actions": {
                "striker": { "cast_time": "1", "cooldown": 1000.0,
                             "measure": "cast_start",
                             "damage": { "stats": {} } },
                "comet":   { "cast_time": "0", "damage": { "stats": {} } }
              },
              "buffs": {
                "empower": { "duration": 100.0,
                             "contributions": [ { "bucket": "boost", "value": 100.0 } ] }
              },
              "procs": {
                "gift": { "trigger": "on_cast", "chance": "1",
                          "actions": ["striker"],
                          "effects": [ { "apply_buff": "empower" },
                                       { "cast_action": "comet" } ] }
              },
              "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "striker" } ] }"#;
            let report = ev_json(&plan, &build, simdef, rot, 10);
            assert_eq!(report.actions["striker"].casts, 1);
            assert_eq!(report.actions["comet"].casts, 1);
            assert!(
                close(report.actions["striker"].damage, 100.0),
                "striker: got {} — its cast-start snapshot predates empower",
                report.actions["striker"].damage
            );
            assert!(
                close(report.actions["comet"].damage, 200.0),
                "comet: got {} — a free cast measures the LIVE ambient world \
                 at its own instant (100 would mean it was frozen to the \
                 outer cast's snapshot)",
                report.actions["comet"].damage
            );
        }

        // --------------------------------------------------------------
        // `hits_per_use` is part of the measurement, at the SAME instant
        // as the rest of it (fix-round pin: re-evaluating it at
        // completion survived every other test, because no fixture gave
        // it a time-dependent expression). `volley` is a 1s cast with a
        // LITERAL `dmg: 10` and `hits_per_use: "time"` over 5s — the
        // hits channel is the only thing that can move:
        //   cast_complete (default): 10 × (1+2+3+4+5) = 150
        //   cast_start:              10 × (0+1+2+3+4) = 100
        // Mutation: read `hits_per_use` at completion under cast_start →
        // the 100 becomes 150.
        // --------------------------------------------------------------
        #[test]
        fn hits_per_use_is_measured_at_the_same_instant_as_the_overlay() {
            let plan = minimal_plan();
            let build = minimal_build();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{ "volley": {{ "cast_time": "1",
                             "damage": {{ "stats": {{ "dmg": 10.0,
                                                      "hits_per_use": "time" }} }} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "volley" } ] }"#;
            let complete = ev_json(&plan, &build, &with_defaults(""), rot, 5);
            assert!(
                close(complete.total.total_damage, 150.0),
                "default: got {} — want 10×(1+2+3+4+5), hits read at the \
                 completion instants",
                complete.total.total_damage
            );
            let start = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "measure": "cast_start" },"#),
                rot,
                5,
            );
            assert!(
                close(start.total.total_damage, 100.0),
                "cast_start: got {} — want 10×(0+1+2+3+4); the hit count is \
                 part of the ONE measurement, taken at the measured instant \
                 (150 would mean hits_per_use was re-read at completion)",
                start.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // The cast-start capture's INTRA-instant position: AFTER the cost
        // is paid (and the cooldown armed) — the world the cast leaves
        // behind as it starts, exactly as `Measure::CastStart`'s rustdoc
        // states. `caster` costs 40 mana of a 100-cap pool regenerating
        // 5/s, casts once (1000s cooldown), and its overlay reads the
        // paying resource: `dmg = mana`.
        //   cast_start:  measured at t=0, post-cost → 100 − 40 = 60
        //   pre-cost mutant:                          100
        //   cast_complete (the default contrast): t=1, post-cost plus 1s
        //     of regen → 60 + 5 = 65
        // The three values are pairwise distinct, so this pins the
        // position within the instant AND (again) the instant itself.
        // --------------------------------------------------------------
        #[test]
        fn the_cast_start_capture_is_taken_after_the_cost_is_paid() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef = |measure: &str| {
                format!(
                    r#"{{ "resources": {{ "mana": {{ "max": "100",
                                                     "regen_per_sec": "5" }} }},
                         "actions": {{ "caster": {{ "cast_time": "1",
                             "cooldown": 1000.0, {measure}
                             "cost": {{ "mana": 40.0 }},
                             "damage": {{ "stats": {{ "dmg": "mana" }} }} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "caster" } ] }"#;
            let start = ev_json(
                &plan,
                &build,
                &simdef(r#""measure": "cast_start","#),
                rot,
                10,
            );
            assert_eq!(start.actions["caster"].casts, 1);
            assert!(
                close(start.actions["caster"].damage, 60.0),
                "cast_start: got {} — want 100 − 40, the POST-cost pool \
                 (100 would mean the capture ran before pay_cost; 65 that \
                 it ran at completion)",
                start.actions["caster"].damage
            );
            let complete = ev_json(&plan, &build, &simdef(""), rot, 10);
            assert!(
                close(complete.actions["caster"].damage, 65.0),
                "default: got {} — want 60 + 5×1s regen at completion",
                complete.actions["caster"].damage
            );
        }

        // --------------------------------------------------------------
        // The DAMAGE query's phase half under cast_start, in-suite (the
        // example-level 1837.5 → 2175 contrast in `poe2_triggers` was
        // the only witness before this pin — every other measurement
        // fixture here is condition-free). `tag` (instant, utility)
        // applies `mark` (drives `marked`, 0.5s) and the decision chain
        // then begins `beam` (1s, cast_start) at the SAME t=0 — so mark
        // is live at beam's cast start and EXPIRED by its completion.
        //   hit = dmg × (1 + marked), dmg 100:
        //   cast_start:              measured at t=0, marked 1 → 200
        //   cast_complete (default): measured at t=1, marked 0 → 100
        // Mutation: evaluating beam's damage against the LIVE phase at
        // completion (instead of the snapshot's) sends the 200 to 100.
        // --------------------------------------------------------------
        #[test]
        fn the_damage_querys_phase_half_reads_the_snapshot_under_cast_start() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "conditions": ["marked"],
                     "pipeline": [ { "name": "hit", "expr": "dmg * (1 + marked)" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let simdef = |measure: &str| {
                format!(
                    r#"{{ "actions": {{
                           "tag":  {{ "cast_time": "0", "cooldown": 1000.0,
                                      "effects": [ {{ "apply_buff": "mark" }} ] }},
                           "beam": {{ "cast_time": "1", "cooldown": 1000.0, {measure}
                                      "damage": {{ "stats": {{}} }} }} }},
                         "buffs": {{ "mark": {{ "duration": 0.5,
                                                "conditions": {{ "marked": 1.0 }} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "tag" }, { "action": "beam" } ] }"#;
            let start = ev_json(
                &plan,
                &build,
                &simdef(r#""measure": "cast_start","#),
                rot,
                10,
            );
            assert!(
                close(start.actions["beam"].damage, 200.0),
                "cast_start: got {} — want 100 × (1 + 1), the snapshot's \
                 phase carrying `marked` from t=0 (100 would mean the \
                 damage query read the LIVE phase at completion, where \
                 mark is long expired)",
                start.actions["beam"].damage
            );
            let complete = ev_json(&plan, &build, &simdef(""), rot, 10);
            assert!(
                close(complete.actions["beam"].damage, 100.0),
                "default: got {} — mark expired at t=0.5, before the \
                 completion measurement",
                complete.actions["beam"].damage
            );
        }

        // --------------------------------------------------------------
        // An INSTANT cast is measured at the completion position even
        // under cast_start — the two share the wall-clock instant, and
        // the completion transaction's intra-instant position wins
        // (post-`gain`, post-`casts` increment). The discriminating
        // observable is `casts.<self>` counting from 1: `pulse` is a
        // ZERO-time cast on a 1s cooldown over 3s (casts at t=0,1,2 —
        // the t=3 wake is at the horizon, where nothing begins), with
        // `dmg = 100 * casts.pulse`:
        //   either measure: 100 × (1+2+3) = 600
        // and the equality with the default run is asserted alongside
        // the literal. Mutation: capturing at the begin position for an
        // instant cast (pre-increment) → 100 × (0+1+2) = 300. NB the
        // epsilon-cast_time discontinuity is deliberate and documented
        // on `Measure`: at cast_time 1 this same expression pins 300
        // (`casts_self_excludes_the_in_flight_cast_under_cast_start`).
        // --------------------------------------------------------------
        #[test]
        fn an_instant_cast_is_measured_at_the_completion_position_even_under_cast_start() {
            let plan = minimal_plan();
            let build = minimal_build();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{ "pulse": {{ "cast_time": "0", "cooldown": 1.0,
                             "damage": {{ "stats": {{ "dmg": "100 * casts.pulse" }} }} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "pulse" } ] }"#;
            let start = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "measure": "cast_start" },"#),
                rot,
                3,
            );
            assert_eq!(start.actions["pulse"].casts, 3);
            assert!(
                close(start.total.total_damage, 600.0),
                "instant + cast_start: got {} — want 100×(1+2+3), the \
                 completion position (300 would mean the capture ran at \
                 the begin position, pre-increment)",
                start.total.total_damage
            );
            let complete = ev_json(&plan, &build, &with_defaults(""), rot, 3);
            assert!(
                close(start.total.total_damage, complete.total.total_damage),
                "for an instant cast the two measures must be the same \
                 number: {} vs {}",
                start.total.total_damage,
                complete.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // The EV `on_crit` weight under cast_start: part of the ONE
        // measurement, read off the snapshot's build and phase at the
        // measured instant. `zapper`'s overlay sets
        // `crit_chance = 100 − 100 * time`, so at its cast start (t=0)
        // the hit is a CERTAIN crit and at its completion (t=1) it
        // cannot crit at all; the base build's crit_chance is 0.
        //   damage: 100 × (1 + P(crit)×(factor−1)) = 100 × 2 = 200
        //   `surge` (on_crit, chance 1): acc += 1 × weight 1 → fires → 1
        // Mutation: evaluating the crit weight at completion against the
        // live world → weight 0 → surge never fires (and 100 damage
        // would mean the damage query moved too).
        // --------------------------------------------------------------
        #[test]
        fn the_ev_on_crit_weight_is_part_of_the_cast_start_measurement() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "crit_chance"],
                     "events": { "crit": { "chance": "crit_chance / 100",
                                            "factor": "2" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "crit_chance": 0.0 } }"#)
                    .unwrap();
            let simdef = r#"{
              "actions": {
                "zapper": { "cast_time": "1", "cooldown": 1000.0,
                            "measure": "cast_start",
                            "damage": { "stats": { "crit_chance": "100 - 100 * time" } } }
              },
              "buffs": { "spark": { "duration": 1.0 } },
              "procs": {
                "surge": { "trigger": "on_crit", "chance": "1",
                           "effects": [ { "apply_buff": "spark" } ] }
              },
              "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "zapper" } ] }"#;
            let report = ev_json(&plan, &build, simdef, rot, 10);
            assert!(
                close(report.actions["zapper"].damage, 200.0),
                "zapper: got {} — want 100 × 2, a certain crit in the \
                 cast-start world",
                report.actions["zapper"].damage
            );
            assert_eq!(
                report.proc_counts["surge"], 1,
                "surge must fire once: the on_crit weight is the \
                 snapshot's (0 fires would mean the weight was read at \
                 completion, where the overlay's crit_chance is 0)"
            );
        }
    }

    // ==================================================================
    // P8d — `defaults.event_order`: which of two COINCIDENT queue
    // entries resolves first. `scheduled` (default) is the 0.3.0
    // `(time, seq)` order, bit-identical — proven by the untouched
    // suite plus the byte-identical `diablo4_rotation` MC block;
    // `completions_first` ranks every `CastComplete` ahead of every
    // coincident `BuffExpire`/`PhaseBoundary`/`Wake`, `seq` breaking
    // ties within a class. Implementation is rank-at-push: `QueueItem`
    // carries a `class_rank` computed from (event kind, the SimPlan's
    // order) when the item is pushed, and `Ord` is `(time, class_rank,
    // seq)` — see `class_rank`'s doc comment.
    // ==================================================================
    mod event_order {
        use super::*;
        use crate::scenario::Scenario;

        fn dummy(seconds: u32) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
            ))
            .unwrap()
        }

        /// Parse-and-run helper (EV mode) — as in `mod measurement`,
        /// every fixture is the JSON a config author would write, since
        /// the knob under test IS config surface.
        fn ev_json(
            plan: &Plan,
            build: &BuildState,
            simdef_json: &str,
            rotation_json: &str,
            scenario: &Scenario,
        ) -> SimReport {
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation = serde_json::from_str(rotation_json).unwrap();
            let sim_plan = sim_compile(plan, &simdef, &rotation).unwrap();
            run(plan, &sim_plan, build, scenario, Mode::Expected).unwrap()
        }

        /// `hit = dmg * boost` — a product bucket a buff can double, so
        /// "did the cast measure WITH its buff?" is a factor of 2 in the
        /// damage number.
        fn boost_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "buckets": { "boost": { "fold": "product" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * boost" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        // --------------------------------------------------------------
        // THE CAST-GRID COLLISION, ordering flavor — the exec-level twin
        // of `examples/poe2_triggers.rs`' shock-at-2.0 contrast (P7e
        // footgun; `sim` module docs, "A buff expiring on the cast
        // grid").
        //
        // `bolt` (1s cast, 2s cooldown) applies `charge` (duration 2.0 —
        // EXACTLY the cast cadence; ×2 via the product bucket) at each
        // completion, under the default `cast_complete` measure. Bolts
        // begin t=0,2,4,6,8 and complete t=1,3,5,7,9 (10s fight, 5
        // casts); the `charge` applied at completion t expires at t+2 —
        // the NEXT completion's instant. Both queue entries share that
        // instant, and the `BuffExpire` was scheduled at the PREVIOUS
        // application:
        //
        //   scheduled (default): the expiry holds the lower `seq` and
        //     resolves first — every bolt measures BARE, then re-applies
        //     the buff it just lost:            5 × 100        =  500
        //   completions_first: the completion outranks the expiry — the
        //     bolt measures WITH its still-live charge, and its
        //     reapplication bumps the buff generation, so the coincident
        //     expiry is STALE (a no-op):        100 + 4 × 200  =  900
        //
        // The uptime is 0.9 in BOTH runs (live [1, 10] — the window
        // never visibly lapses either way: zero-width gap under
        // `scheduled`, stale expiry under `completions_first`). That
        // restates the footgun's signature — the integrated columns
        // cannot see the collision; only damage moves.
        //
        // The explicit `"scheduled"` run is asserted equal to the
        // omitted-block run — the default × override identity cell.
        // Mutations this kills: flip the rank table (completions rank 1,
        // the rest 0) and the 900 collapses to 500; drop the rank from
        // `QueueItem::cmp` and likewise.
        // --------------------------------------------------------------
        #[test]
        fn completions_first_lets_a_cast_measure_the_buff_it_refreshes_on_the_grid() {
            let plan = boost_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{ "bolt": {{ "cast_time": "1", "cooldown": 2.0,
                             "damage": {{ "stats": {{}} }},
                             "apply_buff": ["charge"] }} }},
                         "buffs": {{ "charge": {{ "duration": 2.0,
                             "contributions": [ {{ "bucket": "boost", "value": 100.0 }} ] }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "bolt" } ] }"#;
            let ten = dummy(10);

            let omitted = ev_json(&plan, &build, &with_defaults(""), rot, &ten);
            assert_eq!(omitted.actions["bolt"].casts, 5);
            assert!(
                close(omitted.total.total_damage, 500.0),
                "default (scheduled): got {} — want 5×100, every bolt \
                 measured bare (the expiry resolved first)",
                omitted.total.total_damage
            );

            let explicit = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "event_order": "scheduled" },"#),
                rot,
                &ten,
            );
            assert!(
                close(explicit.total.total_damage, omitted.total.total_damage),
                "an explicit `scheduled` must be the omitted default: {} vs {}",
                explicit.total.total_damage,
                omitted.total.total_damage
            );

            let cf = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "event_order": "completions_first" },"#),
                rot,
                &ten,
            );
            assert_eq!(cf.actions["bolt"].casts, 5, "the cadence is untouched");
            assert!(
                close(cf.total.total_damage, 900.0),
                "completions_first: got {} — want 100 + 4×200, every bolt \
                 after the first measured WITH its still-live charge",
                cf.total.total_damage
            );
            for (label, r) in [("scheduled", &omitted), ("completions_first", &cf)] {
                assert!(
                    close(r.buffs["charge"].uptime, 0.9),
                    "{label}: uptime must be 0.9 — the integrated column \
                     cannot see the collision in EITHER order: got {}",
                    r.buffs["charge"].uptime
                );
            }
        }

        // --------------------------------------------------------------
        // THE ZERO-WEIGHT-FINAL-PHASE FLIP — the `completions_first`
        // cell of `mod horizon`'s
        // `a_zero_weight_final_phase_takes_the_horizon_cast_by_the_seq_rule`
        // (whose 900 / 250 / 1150 pin stays green untouched: that IS the
        // `scheduled` cell).
        //
        // Same fixture: phases `[main: 10, epilogue: 0]`, epilogue
        // overriding `dmg` to 250, a 1s `filler` spammed, so a
        // `PhaseBoundary` (scheduled at construction — the far lower
        // `seq`) and the 10th `CastComplete` (scheduled at t=9) share
        // t=10. Under `completions_first` the completion outranks the
        // boundary regardless of `seq`, so the 10th cast is measured
        // under — and attributed to — `main`:
        //
        //   main     = casts at t=1..10 = 10 × 100 = 1000, dps 100
        //   epilogue = nothing          =        0, dps 0
        //   total    = 1000 over 10s    = 100 dps, 10 casts
        //
        // The 0.3.0 pin called the old attribution "a CONSEQUENCE of
        // draining the horizon in scheduling order, not a designed
        // choice". THIS attribution is the designed one: the knob's
        // whole meaning is that a completion beats a coincident
        // boundary, and the flipped cell is pinned as such (spec P8d).
        // Horizon-drain semantics are unchanged — the cast still
        // RESOLVES either way; only its measuring phase moves.
        // --------------------------------------------------------------
        #[test]
        fn a_zero_weight_final_phase_cast_flips_to_the_old_phase_under_completions_first() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "main", "weight": 10 },
                                 { "name": "epilogue", "weight": 0,
                                   "stats": { "dmg": 250.0 } } ] }"#,
            )
            .unwrap();
            let simdef = r#"{
              "defaults": { "event_order": "completions_first" },
              "actions": { "filler": { "cast_time": "1",
                                       "damage": { "stats": {} } } },
              "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "filler" } ] }"#;
            let report = ev_json(&plan, &build, simdef, rot, &scenario);

            assert_eq!(report.actions["filler"].casts, 10);
            assert!(
                close(report.phases[0].total_damage, 1000.0),
                "main: got {} — want 10×100, the horizon cast measured \
                 under the OLD phase (900 would mean the boundary still \
                 resolved first)",
                report.phases[0].total_damage
            );
            assert!(
                close(report.phases[0].dps, 100.0),
                "got {}",
                report.phases[0].dps
            );
            assert!(
                close(report.phases[1].total_damage, 0.0),
                "epilogue: got {} — want 0, nothing lands in the \
                 zero-width phase under this ordering",
                report.phases[1].total_damage
            );
            assert!(
                close(report.phases[1].dps, 0.0),
                "got {}",
                report.phases[1].dps
            );
            assert!(
                close(report.total.total_damage, 1000.0),
                "got {}",
                report.total.total_damage
            );
            assert!(close(report.total.dps, 100.0), "got {}", report.total.dps);
        }

        // --------------------------------------------------------------
        // SEEDED MC DETERMINISM under `completions_first`: `seq` still
        // breaks every residual tie (within a class), so the event
        // order — and therefore the RNG draw order — stays a pure
        // function of (config, seed). The fixture is the cast-grid
        // collision above PLUS a fractional-chance proc, so the run has
        // real Bernoulli draws AND exercises the reordered instants.
        // Same seed twice → byte-identical serialized report.
        // --------------------------------------------------------------
        #[test]
        fn mc_same_seed_twice_is_byte_identical_under_completions_first() {
            let plan = boost_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let simdef_json = r#"{
              "defaults": { "event_order": "completions_first" },
              "actions": { "bolt": { "cast_time": "1", "cooldown": 2.0,
                  "damage": { "stats": {} },
                  "apply_buff": ["charge"] } },
              "buffs": { "charge": { "duration": 2.0,
                  "contributions": [ { "bucket": "boost", "value": 100.0 } ] },
                         "glow": { "duration": 0.5 } },
              "procs": { "spark": { "trigger": "on_cast", "chance": "0.5",
                                    "apply_buff": "glow" } },
              "damage_objective": "hit" }"#;
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation =
                serde_json::from_str(r#"{ "rules": [ { "action": "bolt" } ] }"#).unwrap();
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            let mc = || {
                run(
                    &plan,
                    &sim_plan,
                    &build,
                    &dummy(10),
                    Mode::MonteCarlo {
                        iterations: 16,
                        seed: 7,
                    },
                )
                .unwrap()
            };
            let a = serde_json::to_string(&mc()).unwrap();
            let b = serde_json::to_string(&mc()).unwrap();
            assert_eq!(a, b, "same seed twice must be byte-identical");
        }

        // --------------------------------------------------------------
        // WITHIN THE REST CLASS, `seq` STILL DECIDES — the pin behind
        // the "within a class, `seq` still decides" sentence the docs
        // state in three places ([`EventOrder`], `class_rank`, the
        // CHANGELOG). Without it, splitting the rest class into
        // sub-ranks (`BuffExpire → 1, PhaseBoundary → 2, Wake → 3`)
        // passed the ENTIRE suite: no fixture made two REST-class
        // events at one instant observably order-dependent under
        // `completions_first` (review probe — the 8th consecutive
        // surviving mutation on documented-but-unpinned semantics).
        //
        // The fixture makes a `BuffExpire` and a `PhaseBoundary` share
        // an instant, with an INSTANT cast whose eligibility flips at
        // the expiry and whose damage names the phase it measured
        // under:
        //
        //   phases [p1: 5, p2: 5], p2 overriding `dmg` 100 → 250
        //   `opener` (instant, cd 1000): applies `x` (duration 5) at t=0
        //   `spike`  (instant, cd 1000, `when: buff.x == 0`): damage
        //
        //   t=0  opener casts instantly, applies x → BuffExpire at t=5
        //        (seq AFTER the construction-scheduled boundary's);
        //        spike gated (buff.x is 1); idle otherwise.
        //   t=5  the coincidence, both events rest-class (rank 1) under
        //        `completions_first`, so `seq` decides:
        //          boundary (lower seq) → phase p2 becomes current; the
        //            retry still finds spike gated — `buff.x` reads the
        //            INSTANCE LIST, which the expiry event has not yet
        //            dropped (event-driven, not a time comparison);
        //          expiry → x drops → retry: spike casts instantly,
        //            measured under p2 → 250, attributed to p2.
        //
        //   → spike 250, phases [0, 250], total 250 over 10s = 25 dps.
        //
        // The `scheduled` run is asserted EQUAL: within the rest class
        // the `completions_first` order IS the scheduled order — that
        // equality is the claim under pin. Under the rank split above,
        // the expiry (sub-rank 1) beats the boundary (sub-rank 2), the
        // spike fires under p1 → 100, attributed to p1 — both the
        // literal and the equality die. Mutation-proven with exactly
        // that split.
        // --------------------------------------------------------------
        #[test]
        fn within_the_rest_class_seq_still_decides_under_completions_first() {
            let plan = minimal_plan();
            let build = minimal_build();
            let scenario: Scenario = serde_json::from_str(
                r#"{ "phases": [ { "name": "p1", "weight": 5 },
                                 { "name": "p2", "weight": 5,
                                   "stats": { "dmg": 250.0 } } ] }"#,
            )
            .unwrap();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{
                           "opener": {{ "cast_time": "0", "cooldown": 1000.0,
                                        "apply_buff": ["x"] }},
                           "spike":  {{ "cast_time": "0", "cooldown": 1000.0,
                                        "damage": {{ "stats": {{}} }} }}
                         }},
                         "buffs": {{ "x": {{ "duration": 5.0 }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "opener" },
                                      { "action": "spike",
                                        "when": "buff.x == 0" } ] }"#;
            let cf = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "event_order": "completions_first" },"#),
                rot,
                &scenario,
            );
            assert_eq!(cf.actions["spike"].casts, 1);
            assert!(
                close(cf.actions["spike"].damage, 250.0),
                "spike: got {} — want 250: the boundary (lower seq) must \
                 resolve before the coincident expiry, so the expiry's \
                 retry casts spike under p2 (100 would mean the rest \
                 class was sub-ranked and the expiry jumped the queue)",
                cf.actions["spike"].damage
            );
            assert!(
                close(cf.phases[0].total_damage, 0.0) && close(cf.phases[1].total_damage, 250.0),
                "attribution must follow: p1 {} / p2 {}",
                cf.phases[0].total_damage,
                cf.phases[1].total_damage
            );
            // Within the rest class, `completions_first` IS the
            // scheduled order — the equality is the documented claim.
            let sched = ev_json(&plan, &build, &with_defaults(""), rot, &scenario);
            assert_eq!(
                serde_json::to_string(&sched).unwrap(),
                serde_json::to_string(&cf).unwrap(),
                "two coincident rest-class events must resolve by seq \
                 under BOTH settings"
            );
        }

        // --------------------------------------------------------------
        // THE `Wake` CLASS ASSIGNMENT — stated honestly: it has NO
        // observable consequence, and this test pins WHY-shaped
        // evidence, not a behavioral difference, because none can be
        // constructed. A `Wake` coincident with a `CastComplete` means a
        // cast is in flight at that instant (it completes there), so
        // `mid_cast` is true until the completion is processed:
        //
        //   - Wake first (scheduled): its decision retry hits the
        //     `mid_cast` early-return in `attempt_decision` — a no-op.
        //   - Completion first (completions_first): the completion's own
        //     post-event retry already ran; the Wake's retry re-runs the
        //     identical decision against unchanged state (a `Wake`
        //     mutates nothing) — idempotent.
        //
        // So the assignment `Wake → rank 1` is pinned as HARMLESS rather
        // than observable: a fixture that engineers the coincidence
        // produces byte-identical reports under both orders. The
        // completions-first-beats-Wake claim is real but invisible;
        // what IS behaviorally visible for the knob is the
        // BuffExpire/PhaseBoundary evidence in the two tests above.
        //
        // The coincidence, hand-worked (10s fight, `hit = dmg` = 100):
        //   `nova`   1s cast, 6s cooldown, applies `gate` (duration 1)
        //   `filler` 4s cast, `when: buff.gate == 0`
        //   t=0  decision: nova ready → begin (cd ready at 6)
        //   t=1  nova completes (100), applies gate (expires t=2) →
        //        retry: nova on cd (candidate 6), filler `when` false →
        //        Wake SCHEDULED AT t=6            (the lower seq)
        //   t=2  gate expires → retry: filler eligible → begin, 4s cast
        //        → CastComplete SCHEDULED AT t=6  (the higher seq)
        //   t=6  the coincidence: Wake vs filler's completion (100).
        //        Either order: the completion's retry begins nova
        //        (cd_ready 6 <= 6), the Wake's retry no-ops.
        //   t=7  nova completes (100), applies gate → wake at cd 12
        //   t=8  gate expires → filler begins, would complete t=12 —
        //        past the horizon, never counted.
        //   → nova 2 casts, filler 1, total 300, both orders.
        // --------------------------------------------------------------
        #[test]
        fn a_wake_coinciding_with_a_completion_is_ordering_invisible_by_construction() {
            let plan = minimal_plan();
            let build = minimal_build();
            let with_defaults = |block: &str| {
                format!(
                    r#"{{ {block}
                         "actions": {{
                           "nova":   {{ "cast_time": "1", "cooldown": 6.0,
                                        "damage": {{ "stats": {{}} }},
                                        "apply_buff": ["gate"] }},
                           "filler": {{ "cast_time": "4",
                                        "damage": {{ "stats": {{}} }} }}
                         }},
                         "buffs": {{ "gate": {{ "duration": 1.0 }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let rot = r#"{ "rules": [ { "action": "nova" },
                                      { "action": "filler",
                                        "when": "buff.gate == 0" } ] }"#;
            let ten = dummy(10);
            let scheduled = ev_json(&plan, &build, &with_defaults(""), rot, &ten);
            let cf = ev_json(
                &plan,
                &build,
                &with_defaults(r#""defaults": { "event_order": "completions_first" },"#),
                rot,
                &ten,
            );
            // The derived timeline actually ran (nova's second cast can
            // only begin at exactly t=6 — the engineered instant).
            assert_eq!(scheduled.actions["nova"].casts, 2);
            assert_eq!(scheduled.actions["filler"].casts, 1);
            assert!(
                close(scheduled.total.total_damage, 300.0),
                "got {}",
                scheduled.total.total_damage
            );
            assert_eq!(
                serde_json::to_string(&scheduled).unwrap(),
                serde_json::to_string(&cf).unwrap(),
                "a Wake/CastComplete coincidence must be invisible to the \
                 ordering knob — the wake's retry is mid_cast-gated before \
                 the completion and idempotent after it"
            );
        }
    }

    // ==================================================================
    // P8e — `proc_rolls` (`per_cast` | `per_hit`): how a proc's chance
    // is rolled against one damaging cast's hits. Every fixture is the
    // JSON a config author would write (the `mod event_order` style —
    // the knob under test IS config surface). The shared cadence: `nova`
    // (1s cast, `hits_per_use` 5) spammed for `weight` seconds → casts
    // complete at t=1..weight, 5 measured hits each.
    // ==================================================================
    mod proc_rolls {
        use super::*;
        use crate::scenario::Scenario;

        fn dummy(seconds: u32) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
            ))
            .unwrap()
        }

        fn compile_json(plan: &Plan, simdef_json: &str, rotation_json: &str) -> SimPlan {
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation = serde_json::from_str(rotation_json).unwrap();
            sim_compile(plan, &simdef, &rotation).unwrap()
        }

        fn ev_json(
            plan: &Plan,
            build: &BuildState,
            simdef_json: &str,
            rotation_json: &str,
            scenario: &Scenario,
        ) -> SimReport {
            let sim_plan = compile_json(plan, simdef_json, rotation_json);
            run(plan, &sim_plan, build, scenario, Mode::Expected).unwrap()
        }

        /// `ev_json`'s Monte Carlo twin — the shared run shape of every
        /// MC fixture in this module.
        fn mc_json(
            plan: &Plan,
            build: &BuildState,
            simdef_json: &str,
            rotation_json: &str,
            scenario: &Scenario,
            iterations: u32,
            seed: u64,
        ) -> SimReport {
            let sim_plan = compile_json(plan, simdef_json, rotation_json);
            run(
                plan,
                &sim_plan,
                build,
                scenario,
                Mode::MonteCarlo { iterations, seed },
            )
            .unwrap()
        }

        const NOVA_ROT: &str = r#"{ "rules": [ { "action": "nova" } ] }"#;

        /// The shared 5-hit spam fixture: `nova` under `minimal_plan`
        /// (`hit = dmg`), one `glow` buff for procs to apply, and the
        /// caller's `defaults` block + `procs` map spliced in.
        fn nova_simdef(defaults: &str, procs: &str) -> String {
            format!(
                r#"{{ {defaults}
                     "actions": {{ "nova": {{ "cast_time": "1",
                         "damage": {{ "stats": {{ "hits_per_use": 5 }} }} }} }},
                     "buffs": {{ "glow": {{ "duration": 0.5 }} }},
                     "procs": {procs},
                     "damage_objective": "hit" }}"#
            )
        }

        /// A branched plan for the `on_crit` fixtures: `hit = dmg ×
        /// event_factors`, one `crit` event whose chance is the bare
        /// `cc` stat (so the build sets P(crit) directly).
        fn crit_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "cc"],
                     "events": { "crit": { "chance": "cc", "factor": "1.5" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        // --------------------------------------------------------------
        // THE EV FRACTIONAL PIN (the P7 vacuity lesson: chance 1 cannot
        // discriminate accumulator semantics). on_hit chance 0.2, icd 0,
        // hits_per_use 5, 20 casts (t=1..20):
        //
        //   per_cast — ONE roll per cast, hits-blind: acc += 0.2/cast,
        //     crossings at casts 5, 10, 15, 20            →  4 fires
        //   per_hit  — one roll per HIT: acc += 0.2/hit = +1.0/cast,
        //     a crossing at the 5th hit of EVERY cast     → 20 fires
        //
        //   (f64 footnote: the 0.2 chain is EXACT here — five additions
        //   of the f64 nearest 0.2 land on exactly 1.0, `acc -= 1.0`
        //   returns exactly 0.0, and the sequence repeats without drift
        //   across all 100 per-hit additions, so `PROC_FIRE_EPSILON` is
        //   never even consulted; verified by walking the chain in f64.)
        //
        // The explicit `per_cast` run is asserted byte-equal to the
        // omitted-default run — the default × override identity cell.
        // Mutation this kills: dropping the per-hit loop (roll count
        // forced to 1) collapses 20 → 4.
        // --------------------------------------------------------------
        #[test]
        fn ev_per_hit_feeds_the_accumulator_once_per_measured_hit() {
            let plan = minimal_plan();
            let build = minimal_build();
            let spark = |rolls: &str| {
                nova_simdef(
                    "",
                    &format!(
                        r#"{{ "spark": {{ "trigger": "on_hit", "chance": "0.2",
                                          "apply_buff": "glow"{rolls} }} }}"#
                    ),
                )
            };
            let twenty = dummy(20);

            let omitted = ev_json(&plan, &build, &spark(""), NOVA_ROT, &twenty);
            assert_eq!(omitted.actions["nova"].casts, 20);
            assert_eq!(
                omitted.proc_counts["spark"], 4,
                "per_cast (default): got {:?} — want crossings at casts 5/10/15/20",
                omitted.proc_counts
            );

            let explicit = ev_json(
                &plan,
                &build,
                &spark(r#", "rolls": "per_cast""#),
                NOVA_ROT,
                &twenty,
            );
            assert_eq!(
                serde_json::to_string(&explicit).unwrap(),
                serde_json::to_string(&omitted).unwrap(),
                "an explicit `per_cast` must be the omitted default"
            );

            let per_hit = ev_json(
                &plan,
                &build,
                &spark(r#", "rolls": "per_hit""#),
                NOVA_ROT,
                &twenty,
            );
            assert_eq!(
                per_hit.actions["nova"].casts, 20,
                "the cadence is untouched"
            );
            assert_eq!(
                per_hit.proc_counts["spark"], 20,
                "per_hit: got {:?} — want one crossing at the 5th hit of \
                 every cast (acc += 0.2 × 5 per cast)",
                per_hit.proc_counts
            );
        }

        // --------------------------------------------------------------
        // MC: chance 1, icd 0 — every draw fires, so the fire COUNT is
        // the RNG draw count made visible: per_cast → one draw per cast
        // (20), per_hit → one draw per HIT (100). Chance 1 is fine HERE
        // (the vacuity lesson is about accumulator semantics; MC has no
        // accumulator — what's under test is the number of Bernoulli
        // draws). Same-seed determinism is asserted in BOTH settings
        // (serialized byte-equality, two runs).
        // --------------------------------------------------------------
        #[test]
        fn mc_per_hit_draws_once_per_measured_hit() {
            let plan = minimal_plan();
            let build = minimal_build();
            let spark = |rolls: &str| {
                nova_simdef(
                    "",
                    &format!(
                        r#"{{ "spark": {{ "trigger": "on_hit", "chance": "1",
                                          "apply_buff": "glow"{rolls} }} }}"#
                    ),
                )
            };
            let twenty = dummy(20);
            let mc =
                |simdef_json: &str| mc_json(&plan, &build, simdef_json, NOVA_ROT, &twenty, 1, 7);

            let per_cast = mc(&spark(""));
            assert_eq!(per_cast.actions["nova"].casts, 20);
            assert_eq!(
                per_cast.proc_counts["spark"], 20,
                "per_cast: got {:?} — one certain draw per cast",
                per_cast.proc_counts
            );

            let per_hit = mc(&spark(r#", "rolls": "per_hit""#));
            assert_eq!(
                per_hit.proc_counts["spark"], 100,
                "per_hit: got {:?} — one certain draw per hit, 5 × 20",
                per_hit.proc_counts
            );

            for simdef_json in [spark(""), spark(r#", "rolls": "per_hit""#)] {
                let a = serde_json::to_string(&mc(&simdef_json)).unwrap();
                let b = serde_json::to_string(&mc(&simdef_json)).unwrap();
                assert_eq!(a, b, "same seed twice must be byte-identical");
            }
        }

        // --------------------------------------------------------------
        // THE ICD-AT-ONE-INSTANT RULE, pinned as an EQUALITY: all hits
        // of one cast land at the same instant, so any icd > 0 caps
        // fires at ONE per cast even under per_hit — per_hit at icd 3.0
        // must EQUAL per_cast at icd 3.0, fire for fire.
        //
        // Hand-worked (chance 1, icd 3.0, casts complete t=1..20):
        //   t=1  first hit fires (acc/draw certain), arms icd_ready=4;
        //        hits 2..5 of the SAME instant are ICD-gated (now=1 < 4)
        //   t=2, t=3  every hit gated
        //   t=4  ready (4 < 4 is false) → first hit fires, ready=7 …
        //   → fires at t = 1, 4, 7, 10, 13, 16, 19  =  7 fires
        //
        // Asserted in BOTH modes (chance 1 makes MC deterministic).
        // Mutation this kills: dropping the mid-loop ICD gate lets hits
        // 2..5 of the firing cast roll too — per_hit inflates (t=1
        // alone would fire 5×) and the equality breaks.
        // --------------------------------------------------------------
        #[test]
        fn any_positive_icd_caps_per_hit_at_one_fire_per_cast() {
            let plan = minimal_plan();
            let build = minimal_build();
            let spark = |rolls: &str| {
                nova_simdef(
                    "",
                    &format!(
                        r#"{{ "spark": {{ "trigger": "on_hit", "chance": "1",
                                          "icd": 3.0,
                                          "apply_buff": "glow"{rolls} }} }}"#
                    ),
                )
            };
            let twenty = dummy(20);

            let ev_per_cast = ev_json(&plan, &build, &spark(""), NOVA_ROT, &twenty);
            let ev_per_hit = ev_json(
                &plan,
                &build,
                &spark(r#", "rolls": "per_hit""#),
                NOVA_ROT,
                &twenty,
            );
            assert_eq!(
                ev_per_hit.proc_counts["spark"], 7,
                "EV per_hit: got {:?} — want fires at t=1,4,7,10,13,16,19",
                ev_per_hit.proc_counts
            );
            assert_eq!(
                ev_per_hit.proc_counts["spark"], ev_per_cast.proc_counts["spark"],
                "the ICD-at-one-instant rule IS this equality: one cast's \
                 hits share one instant, so icd 3.0 caps both policies at \
                 one fire per open cast"
            );

            let mc =
                |simdef_json: &str| mc_json(&plan, &build, simdef_json, NOVA_ROT, &twenty, 1, 11);
            let mc_per_cast = mc(&spark(""));
            let mc_per_hit = mc(&spark(r#", "rolls": "per_hit""#));
            assert_eq!(mc_per_hit.proc_counts["spark"], 7);
            assert_eq!(
                mc_per_hit.proc_counts["spark"], mc_per_cast.proc_counts["spark"],
                "MC: the gate skips the firing cast's remaining draws, so \
                 the equality holds exactly at chance 1"
            );
        }

        // --------------------------------------------------------------
        // THE DRAW SITS BEHIND THE GATE — the stream-POSITION pin the
        // fire counts alone cannot give (a draw-then-discard spelling
        // fires identically; only later consumers of the RNG stream see
        // the difference). At chance 1 / icd 3.0 each open cast's FIRST
        // hit fires and gates the rest, so a gated hit consuming no
        // draw means the per-hit stream COLLAPSES to the per-cast
        // stream exactly — every subsequent sample coincides. The
        // fixture plants two downstream consumers and pins FULL-REPORT
        // byte-equality between the per_cast and per_hit runs:
        //
        //   - across instants: `crit_plan` samples every nova cast's
        //     crit mask (branched damage), so a shifted stream moves
        //     the sampled damage totals;
        //   - within the instant: `echo` (on_crit, chance 0.5, default
        //     per_cast) draws right after spark's on_hit batch on every
        //     crit cast, so a shifted stream moves its fire pattern.
        //
        // Under draw-then-discard the per_hit run burns 4 extra draws
        // per open cast on gated hits and every later sample shifts —
        // the reports diverge (the killed mutation). 4 iterations so
        // the equality covers per-iteration reseeding too; spark's
        // pooled count stays the hand-worked 7 (chance 1 fires
        // wherever the gate is open, whatever the draws say).
        // --------------------------------------------------------------
        #[test]
        fn mc_gated_hits_consume_no_draw_the_streams_collapse_at_chance_one() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "cc": 0.5 } }"#).unwrap();
            let spark = |rolls: &str| {
                nova_simdef(
                    "",
                    &format!(
                        r#"{{ "spark": {{ "trigger": "on_hit", "chance": "1",
                                          "icd": 3.0,
                                          "apply_buff": "glow"{rolls} }},
                             "echo": {{ "trigger": "on_crit", "chance": "0.5",
                                        "apply_buff": "glow" }} }}"#
                    ),
                )
            };
            let twenty = dummy(20);
            let per_cast = mc_json(&plan, &build, &spark(""), NOVA_ROT, &twenty, 4, 13);
            let per_hit = mc_json(
                &plan,
                &build,
                &spark(r#", "rolls": "per_hit""#),
                NOVA_ROT,
                &twenty,
                4,
                13,
            );
            assert_eq!(per_hit.proc_counts["spark"], 7);
            assert_eq!(
                serde_json::to_string(&per_hit).unwrap(),
                serde_json::to_string(&per_cast).unwrap(),
                "gated hits must consume NO draw: at chance 1 / icd 3 the \
                 per-hit stream collapses to the per-cast stream, so echo's \
                 fires and every sampled damage must coincide — divergence \
                 means a draw landed before the mid-loop gate"
            );
        }

        // --------------------------------------------------------------
        // THE PER-PROC OVERRIDE, all four (default × override) cells in
        // two runs — two procs on ONE trigger in ONE batch, chance 0.2,
        // icd 0, the 4-vs-20 numbers from the fractional pin:
        //
        //   run A, defaults omitted (per_cast):
        //     `steady` (no `rolls`)          → per_cast →  4
        //     `flurry` (`rolls: "per_hit"`)  → per_hit  → 20
        //   run B, `defaults.proc_rolls: per_hit`:
        //     `steady` (`rolls: "per_cast"`) → per_cast →  4
        //     `flurry` (no `rolls`)          → per_hit  → 20
        //
        // Also the multi-proc batch path: both procs roll on every one
        // of the same cast's hit events, independently.
        // --------------------------------------------------------------
        #[test]
        fn the_per_proc_override_wins_over_the_defaults_block_in_both_directions() {
            let plan = minimal_plan();
            let build = minimal_build();
            let twenty = dummy(20);

            let run_a = ev_json(
                &plan,
                &build,
                &nova_simdef(
                    "",
                    r#"{ "steady": { "trigger": "on_hit", "chance": "0.2",
                                     "apply_buff": "glow" },
                         "flurry": { "trigger": "on_hit", "chance": "0.2",
                                     "apply_buff": "glow", "rolls": "per_hit" } }"#,
                ),
                NOVA_ROT,
                &twenty,
            );
            assert_eq!(
                (run_a.proc_counts["steady"], run_a.proc_counts["flurry"]),
                (4, 20),
                "defaults omitted: got {:?}",
                run_a.proc_counts
            );

            let run_b = ev_json(
                &plan,
                &build,
                &nova_simdef(
                    r#""defaults": { "proc_rolls": "per_hit" },"#,
                    r#"{ "steady": { "trigger": "on_hit", "chance": "0.2",
                                     "apply_buff": "glow", "rolls": "per_cast" },
                         "flurry": { "trigger": "on_hit", "chance": "0.2",
                                     "apply_buff": "glow" } }"#,
                ),
                NOVA_ROT,
                &twenty,
            );
            assert_eq!(
                (run_b.proc_counts["steady"], run_b.proc_counts["flurry"]),
                (4, 20),
                "defaults per_hit: got {:?}",
                run_b.proc_counts
            );
        }

        // --------------------------------------------------------------
        // on_crit × per_hit, EV: the crit-probability weight applies PER
        // HIT. Branched plan (`crit` event, chance = the `cc` stat), cc
        // 0.5, proc chance 0.4, hits 5, icd 0, 20 casts:
        //
        //   per-hit accumulation = 0.4 × 0.5 = 0.2 (exact in f64: the
        //   ×0.5 is a pure exponent step) — the SAME chain as the
        //   fractional pin:
        //     per_cast → +0.2/cast → 4 fires
        //     per_hit  → +1.0/cast → 20 fires
        //
        // EV/MC agreement statement (documented on `ProcRolls`, asserted
        // by the pooled-mean regression below): MC samples ONE crit mask
        // per cast — the hits are simultaneous and share it — so under
        // per_hit a crit cast presents 5 draws at 0.4 and a non-crit
        // cast presents none: E[fires] = 20 × 0.5 × 5 × 0.4 = 20 = EV.
        // --------------------------------------------------------------
        #[test]
        fn ev_on_crit_weight_applies_per_hit() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "cc": 0.5 } }"#).unwrap();
            let spark = |rolls: &str| {
                nova_simdef(
                    "",
                    &format!(
                        r#"{{ "spark": {{ "trigger": "on_crit", "chance": "0.4",
                                          "apply_buff": "glow"{rolls} }} }}"#
                    ),
                )
            };
            let twenty = dummy(20);

            let per_cast = ev_json(&plan, &build, &spark(""), NOVA_ROT, &twenty);
            assert_eq!(
                per_cast.proc_counts["spark"], 4,
                "per_cast: got {:?} — acc += 0.4 × 0.5 per cast",
                per_cast.proc_counts
            );

            let per_hit = ev_json(
                &plan,
                &build,
                &spark(r#", "rolls": "per_hit""#),
                NOVA_ROT,
                &twenty,
            );
            assert_eq!(
                per_hit.proc_counts["spark"], 20,
                "per_hit: got {:?} — acc += 0.4 × 0.5 per HIT, five per cast",
                per_hit.proc_counts
            );
        }

        // --------------------------------------------------------------
        // on_crit × per_hit, MC: the hits of one cast share ONE sampled
        // crit mask (simultaneous hits cannot disagree about whether the
        // cast crit), so at chance 1 / icd 0 every CRIT cast contributes
        // EXACTLY 5 fires and every non-crit cast exactly 0 — the fire
        // count is a multiple of 5, whatever the seed. Under the default
        // per_cast crit_rolls; sampling a fresh crit per HIT
        // (crit_rolls per_hit) would break that invariant almost surely
        // (binomial hits per cast), which is what this pin
        // discriminates. cc 0.5 keeps both outcomes live (the count
        // lands strictly between the 0-crit and all-crit extremes for
        // any seed that samples both — asserted loosely).
        // --------------------------------------------------------------
        #[test]
        fn mc_per_hit_draws_share_the_casts_one_sampled_crit_mask() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "cc": 0.5 } }"#).unwrap();
            let simdef_json = nova_simdef(
                "",
                r#"{ "spark": { "trigger": "on_crit", "chance": "1",
                                "apply_buff": "glow", "rolls": "per_hit" } }"#,
            );
            let report = mc_json(&plan, &build, &simdef_json, NOVA_ROT, &dummy(20), 1, 3);
            let fires = report.proc_counts["spark"];
            assert_eq!(
                fires % 5,
                0,
                "got {fires} — one mask per cast means crit casts contribute \
                 exactly 5 fires each at chance 1"
            );
            assert!(
                fires > 0 && fires < 100,
                "got {fires} — cc 0.5 over 20 casts should sample both \
                 branches (0 or 100 would mean the mask never varied)"
            );
        }

        // --------------------------------------------------------------
        // PER-HIT CRIT SAMPLING (slice 3 of #33), Monte Carlo side.
        // `nova` = 5 hits/cast, 20 casts (t=1..20), dmg 100, cc 0.25,
        // crit factor 1.5, `iterations: 1` so every count is exact.
        // ONE `Counted` mask per hit when `crit_rolls` resolves per_hit.
        // --------------------------------------------------------------
        fn crit_nova(hits: &str, crit_rolls: &str, procs: &str) -> String {
            format!(
                r#"{{ "actions": {{ "nova": {{ "cast_time": "1"{crit_rolls},
                         "damage": {{ "stats": {{ "hits_per_use": {hits} }} }} }} }},
                     "buffs": {{ "glow": {{ "duration": 0.5 }} }},
                     "procs": {procs},
                     "damage_objective": "hit" }}"#
            )
        }

        const PER_HIT_CRIT: &str = r#", "crit_rolls": "per_hit""#;
        const PER_CAST_CRIT: &str = r#", "crit_rolls": "per_cast""#;

        fn crit_build_25() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "cc": 0.25 } }"#).unwrap()
        }

        // Procs: `c` on_crit per_hit chance 1 icd 0, `nc` on_non_crit
        // per_hit chance 1 icd 0 — every hit is exactly one of the two,
        // and each crit hit adds 50 over the 100 base. So, EXACT and
        // seed-independent, under per-hit sampling:
        //   c + nc == 100;  total_damage == 100 × 100 + 50 × c.
        // Under the shared per-cast mask `c` is 5 × (crit casts), i.e.
        // ALWAYS a multiple of 5 — so `c % 5 != 0` is the contrast.
        // SEED: 1 — chosen by running: it yields a `c` that is not a
        // multiple of 5 (20260726 gave c = 15, a 1-in-5 coincidence that
        // would not discriminate; seed 2 gives 25).
        const PER_HIT_SEED: u64 = 1;

        #[test]
        fn mc_per_hit_crit_rolls_each_hit_independently() {
            let procs = r#"{
                "c":  { "trigger": "on_crit", "chance": "1", "icd": 0,
                        "apply_buff": "glow", "rolls": "per_hit" },
                "nc": { "trigger": "on_non_crit", "chance": "1", "icd": 0,
                        "apply_buff": "glow", "rolls": "per_hit" } }"#;
            let r = mc_json(
                &crit_plan(),
                &crit_build_25(),
                &crit_nova("5", PER_HIT_CRIT, procs),
                NOVA_ROT,
                &dummy(20),
                1,
                PER_HIT_SEED,
            );
            assert_eq!(r.actions["nova"].casts, 20);
            let (c, nc) = (r.proc_counts["c"], r.proc_counts["nc"]);
            assert_eq!(c + nc, 100, "every hit is exactly one of crit/non-crit");
            assert_eq!(
                r.total.total_damage,
                100.0 * 100.0 + 50.0 * c as f64,
                "each crit hit adds exactly 50 (c = {c})"
            );
            assert_ne!(
                c % 5,
                0,
                "c = {c}: a multiple of 5 means one shared mask per cast"
            );
        }

        // Add `any` on_crit per_cast chance 1 icd 0: under per-hit
        // sampling it fires iff >= 1 of the cast's 5 hits crit, so
        //   any <= 20, any <= c, 5 * any >= c — and STRICTLY
        //   5 * any > c here (equality needs all five hits of every
        //   crit cast to crit, which is exactly the shared-mask world:
        //   there `c == 5 * any` always).
        #[test]
        fn mc_a_per_cast_proc_gates_on_any_hit_crit_under_per_hit_sampling() {
            let procs = r#"{
                "c":   { "trigger": "on_crit", "chance": "1", "icd": 0,
                         "apply_buff": "glow", "rolls": "per_hit" },
                "nc":  { "trigger": "on_non_crit", "chance": "1", "icd": 0,
                         "apply_buff": "glow", "rolls": "per_hit" },
                "any": { "trigger": "on_crit", "chance": "1", "icd": 0,
                         "apply_buff": "glow" },
                "anyn": { "trigger": "on_non_crit", "chance": "1", "icd": 0,
                          "apply_buff": "glow" } }"#;
            let r = mc_json(
                &crit_plan(),
                &crit_build_25(),
                &crit_nova("5", PER_HIT_CRIT, procs),
                NOVA_ROT,
                &dummy(20),
                1,
                PER_HIT_SEED,
            );
            let (c, any) = (r.proc_counts["c"], r.proc_counts["any"]);
            assert!(any <= 20, "any = {any}");
            assert!(any <= c, "any = {any}, c = {c}");
            assert!(5 * any >= c, "any = {any}, c = {c}");
            assert!(
                5 * any > c,
                "any = {any}, c = {c}: equality is the shared-mask world"
            );
            // Every cast has a crit hit or a non-crit hit (or both), so
            // any + anyn >= 20; a first-hit-only gate would make the two
            // exact complements (== 20), while the any-hit gate adds one
            // for every MIXED cast.
            let anyn = r.proc_counts["anyn"];
            assert!(any + anyn > 20, "any = {any}, anyn = {anyn}");
        }

        // The per-hit path cannot matter at n = 1 (one draw either way)
        // nor with no events in the plan (no draw at all): the WHOLE
        // report is byte-identical to the per_cast run.
        #[test]
        fn mc_per_hit_sampling_is_byte_identical_when_it_cannot_matter() {
            let procs = r#"{
                "c": { "trigger": "on_crit", "chance": "0.5", "icd": 0,
                       "apply_buff": "glow" },
                "n": { "trigger": "on_hit", "chance": "0.5", "icd": 0,
                       "apply_buff": "glow", "rolls": "per_hit" } }"#;
            let go = |plan: &Plan, build: &BuildState, hits: &str, cr: &str| {
                serde_json::to_string(&mc_json(
                    plan,
                    build,
                    &crit_nova(hits, cr, procs),
                    NOVA_ROT,
                    &dummy(20),
                    200,
                    7,
                ))
                .unwrap()
            };
            // n = 1, branched plan with a crit event.
            assert_eq!(
                go(&crit_plan(), &crit_build_25(), "1", PER_HIT_CRIT),
                go(&crit_plan(), &crit_build_25(), "1", PER_CAST_CRIT),
                "n = 1"
            );
            // n = 5, no events at all.
            let (mp, mb) = (minimal_plan(), minimal_build());
            assert_eq!(
                go(&mp, &mb, "5", PER_HIT_CRIT),
                go(&mp, &mb, "5", PER_CAST_CRIT),
                "no events"
            );
        }

        // The shortcut pin: per_cast credits `obj * h`, a per-hit SUM
        // credits `obj` n times — for n = 6 and a non-dyadic `obj` they
        // differ by an ulp (652.6644790311026 x 6 = 3915.9868741866153
        // vs 3915.9868741866158 summed). A plan with no events (or n = 1)
        // must therefore take the per_cast path outright. ONE cast, so
        // the ulp is not averaged away by later accumulation.
        #[test]
        fn per_hit_with_no_events_is_byte_identical_for_inexact_damage() {
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 652.6644790311026 } }"#).unwrap();
            let go = |cr: &str| {
                serde_json::to_string(&mc_json(
                    &minimal_plan(),
                    &build,
                    &crit_nova("6", cr, "{}"),
                    NOVA_ROT,
                    &dummy(1),
                    200,
                    7,
                ))
                .unwrap()
            };
            assert_eq!(go(PER_HIT_CRIT), go(PER_CAST_CRIT));
        }

        // A resolved per_hit needs a whole hit count to SAMPLE, procs or
        // not: fractional hits_per_use is a run error naming the knob.
        #[test]
        fn fractional_hits_fail_closed_under_per_hit_crit_sampling() {
            let run_mc = |cr: &str| {
                let sp = compile_json(&crit_plan(), &crit_nova("2.5", cr, "{}"), NOVA_ROT);
                run(
                    &crit_plan(),
                    &sp,
                    &crit_build_25(),
                    &dummy(5),
                    Mode::MonteCarlo {
                        iterations: 3,
                        seed: 1,
                    },
                )
            };
            let e = run_mc(PER_HIT_CRIT).unwrap_err().what;
            for needle in ["crit_rolls", "per_hit", "nova", "2.5"] {
                assert!(e.contains(needle), "missing `{needle}` in: {e}");
            }
            assert!(run_mc(PER_CAST_CRIT).is_ok(), "per_cast samples 2.5 fine");
        }

        // --------------------------------------------------------------
        // PER-HIT CRIT SAMPLING, EV side. `nova` = 5 hits/cast, 20 casts,
        // dmg 100, cc 0.25. Every number is exact in binary
        // (0.75^5 = 243/1024, 0.25^5 = 1/1024), so the accumulators have
        // no rounding drift.
        // --------------------------------------------------------------
        fn ev_crit_nova(crit_rolls: &str, procs: &str) -> SimReport {
            ev_json(
                &crit_plan(),
                &crit_build_25(),
                &crit_nova("5", crit_rolls, procs),
                NOVA_ROT,
                &dummy(20),
            )
        }

        // `rolls: per_cast` is explicit: `defaults.proc_rolls: per_hit`
        // (the resolution-cells test) would otherwise flip the PROC's
        // own axis too, and the cell would stop isolating `crit_rolls`.
        const ANY_CRIT_PROC: &str = r#"{ "any": { "trigger": "on_crit", "chance": "1",
            "icd": 0, "apply_buff": "glow", "rolls": "per_cast" } }"#;

        // per_cast on_crit chance 1 icd 0: weight 1 - 0.75^5 = 781/1024
        // per cast -> 20 casts: sum 15.2539 -> floor = 15 fires.
        // Contrast crit_rolls per_cast: 0.25/cast -> 5.
        #[test]
        fn ev_per_cast_on_crit_under_per_hit_sampling_weights_any_hit_crit() {
            assert_eq!(
                ev_crit_nova(PER_HIT_CRIT, ANY_CRIT_PROC).proc_counts["any"],
                15
            );
            assert_eq!(
                ev_crit_nova(PER_CAST_CRIT, ANY_CRIT_PROC).proc_counts["any"],
                5
            );
        }

        // per_cast on_non_crit chance 1 icd 0: weight 1 - 0.25^5 =
        // 1023/1024 -> sum 19.98 -> 19. Contrast per_cast sampling:
        // 0.75/cast -> 15.
        #[test]
        fn ev_per_cast_on_non_crit_under_per_hit_sampling_weights_any_hit_non_crit() {
            let procs = r#"{ "any": { "trigger": "on_non_crit", "chance": "1",
                "icd": 0, "apply_buff": "glow" } }"#;
            assert_eq!(ev_crit_nova(PER_HIT_CRIT, procs).proc_counts["any"], 19);
            assert_eq!(ev_crit_nova(PER_CAST_CRIT, procs).proc_counts["any"], 15);
        }

        // per_hit on_crit chance 1 icd 0.5 (clears before the next 1 s
        // cast): ONE accumulation of 1 - (1 - 0.25)^5 = 781/1024 per cast
        // -> 15. Contrast per_cast sampling (shared mask: the per-hit
        // accumulation hits 1.0 on the 4th hit every cast) -> 20.
        #[test]
        fn ev_per_hit_icd_proc_under_per_hit_sampling_fires_with_one_minus_one_minus_q_to_the_n() {
            let procs = r#"{ "hit": { "trigger": "on_crit", "chance": "1",
                "icd": 0.5, "apply_buff": "glow", "rolls": "per_hit" } }"#;
            assert_eq!(ev_crit_nova(PER_HIT_CRIT, procs).proc_counts["hit"], 15);
            assert_eq!(ev_crit_nova(PER_CAST_CRIT, procs).proc_counts["hit"], 20);
        }

        // per_hit on_crit chance 1 icd 0: n x 0.25 = 1.25/cast -> 25
        // under BOTH samplings (independent hits and a shared mask have
        // the same per-hit expectation; icd 0 never gates).
        #[test]
        fn ev_per_hit_icd0_proc_is_unchanged_by_crit_sampling() {
            let procs = r#"{ "hit": { "trigger": "on_crit", "chance": "1",
                "icd": 0, "apply_buff": "glow", "rolls": "per_hit" } }"#;
            assert_eq!(ev_crit_nova(PER_HIT_CRIT, procs).proc_counts["hit"], 25);
            assert_eq!(ev_crit_nova(PER_CAST_CRIT, procs).proc_counts["hit"], 25);
        }

        // The four resolution cells end to end (EV, the per_cast on_crit
        // proc from the first test): defaults absent / crit absent -> 5;
        // defaults per_hit / crit absent -> 15; defaults per_hit / crit
        // per_cast -> 5; defaults absent / crit per_hit -> 15.
        #[test]
        fn ev_crit_rolls_resolution_cells_are_each_visible() {
            let go = |defaults: &str, cr: &str| {
                let json =
                    crit_nova("5", cr, ANY_CRIT_PROC).replacen("{", &format!("{{ {defaults}"), 1);
                ev_json(&crit_plan(), &crit_build_25(), &json, NOVA_ROT, &dummy(20)).proc_counts
                    ["any"]
            };
            let per_hit_defaults = r#""defaults": { "proc_rolls": "per_hit" },"#;
            assert_eq!(go("", ""), 5, "absent / absent");
            assert_eq!(go(per_hit_defaults, ""), 15, "defaults per_hit / absent");
            assert_eq!(
                go(per_hit_defaults, PER_CAST_CRIT),
                5,
                "defaults per_hit / crit per_cast"
            );
            assert_eq!(go("", PER_HIT_CRIT), 15, "absent / crit per_hit");
        }

        // n = 1 and no-event plans cannot tell the two samplings apart:
        // the whole EV report is byte-identical. (n = 0 is NOT in this
        // set: see `per_hit_crit_sampling_presents_no_crit_gated_roll_at_zero_hits`.)
        #[test]
        fn ev_per_hit_sampling_is_byte_identical_when_it_cannot_matter() {
            let procs = r#"{
                "c": { "trigger": "on_crit", "chance": "0.5", "icd": 0,
                       "apply_buff": "glow" },
                "n": { "trigger": "on_hit", "chance": "0.5", "icd": 0,
                       "apply_buff": "glow", "rolls": "per_hit" },
                "h": { "trigger": "on_crit", "chance": "0.5", "icd": 0.5,
                       "apply_buff": "glow", "rolls": "per_hit" } }"#;
            let go = |plan: &Plan, build: &BuildState, hits: &str, cr: &str| {
                serde_json::to_string(&ev_json(
                    plan,
                    build,
                    &crit_nova(hits, cr, procs),
                    NOVA_ROT,
                    &dummy(20),
                ))
                .unwrap()
            };
            assert_eq!(
                go(&crit_plan(), &crit_build_25(), "1", PER_HIT_CRIT),
                go(&crit_plan(), &crit_build_25(), "1", PER_CAST_CRIT),
                "n = 1"
            );
            let (mp, mb) = (minimal_plan(), minimal_build());
            assert_eq!(
                go(&mp, &mb, "5", PER_HIT_CRIT),
                go(&mp, &mb, "5", PER_CAST_CRIT),
                "no events"
            );
        }

        // n = 0 with events: per_hit presents NO crit-gated roll (Counted
        // { 0, 0 } in MC, weight 1 - 0.75^0 = 0 in EV), while per_cast
        // still presents a Shared(p) on_crit roll: 20 x 0.25 = 5 fires.
        #[test]
        fn per_hit_crit_sampling_presents_no_crit_gated_roll_at_zero_hits() {
            let json = |cr: &str| crit_nova("0", cr, ANY_CRIT_PROC);
            let ev = |cr: &str| {
                ev_json(
                    &crit_plan(),
                    &crit_build_25(),
                    &json(cr),
                    NOVA_ROT,
                    &dummy(20),
                )
                .proc_counts["any"]
            };
            assert_eq!(ev(PER_HIT_CRIT), 0, "EV per_hit");
            assert_eq!(ev(PER_CAST_CRIT), 5, "EV per_cast twin");
            let mc = mc_json(
                &crit_plan(),
                &crit_build_25(),
                &json(PER_HIT_CRIT),
                NOVA_ROT,
                &dummy(20),
                1,
                PER_HIT_SEED,
            );
            assert_eq!(
                mc.proc_counts.get("any").copied().unwrap_or(0),
                0,
                "MC per_hit"
            );
        }

        // A plan with events but NO "crit" event: crit_chance is 0, so
        // on_non_crit gets Independent { p_hit: 1, hits: 5 } and an icd>0
        // per_hit proc moves. p = 0 -> q = 0.1 -> ONE accumulation of
        // 1 - 0.9^5 = 0.40951 per cast -> 20 casts sum 8.19 -> 8 fires.
        // Twin per_cast sampling: +0.1 per hit until a fire, then the ICD
        // (0.5 s, > hit instant) gates the rest; the fire is at the 10th
        // hit = 2nd cast, ICD clears before the next cast -> a fire every
        // 2 casts -> 10.
        #[test]
        fn ev_per_hit_icd_on_non_crit_moves_without_a_crit_event() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "op"],
                     "events": { "overpower": { "chance": "op", "factor": "1.5" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "op": 0.3 } }"#).unwrap();
            let procs = r#"{ "nc": { "trigger": "on_non_crit", "chance": "0.1",
                "icd": 0.5, "apply_buff": "glow", "rolls": "per_hit" } }"#;
            let go = |cr: &str| {
                ev_json(
                    &plan,
                    &build,
                    &crit_nova("5", cr, procs),
                    NOVA_ROT,
                    &dummy(20),
                )
                .proc_counts["nc"]
            };
            assert_eq!(go(PER_HIT_CRIT), 8);
            assert_eq!(go(PER_CAST_CRIT), 10);
        }

        // A plan with events but no crit-gated proc still resolves the
        // whole-count rule in EV: fractional hits fail closed there too.
        #[test]
        fn ev_fractional_hits_fail_closed_under_per_hit_crit_sampling() {
            let run_ev = |cr: &str| {
                let sp = compile_json(&crit_plan(), &crit_nova("2.5", cr, "{}"), NOVA_ROT);
                run(
                    &crit_plan(),
                    &sp,
                    &crit_build_25(),
                    &dummy(5),
                    Mode::Expected,
                )
            };
            let e = run_ev(PER_HIT_CRIT).unwrap_err().what;
            for needle in ["crit_rolls", "per_hit", "nova", "2.5"] {
                assert!(e.contains(needle), "missing `{needle}` in: {e}");
            }
            assert!(run_ev(PER_CAST_CRIT).is_ok());
        }

        // The spec's P(>=1 crit) contrast, EV vs MC agreement: per_cast
        // on_crit chance 1, icd 0. Per_hit sampling: EV 15, MC mean within
        // 5% of 15.25 (E = 20 x 781/1024); per_cast sampling: EV 5, MC
        // mean within 10% of 5.
        #[test]
        fn five_strike_at_least_one_crit_agrees_between_ev_and_mc() {
            let mc_mean = |cr: &str| {
                mc_json(
                    &crit_plan(),
                    &crit_build_25(),
                    &crit_nova("5", cr, ANY_CRIT_PROC),
                    NOVA_ROT,
                    &dummy(20),
                    2_000,
                    20261126,
                )
                .proc_counts["any"] as f64
            };
            assert_eq!(
                ev_crit_nova(PER_HIT_CRIT, ANY_CRIT_PROC).proc_counts["any"],
                15
            );
            let m = mc_mean(PER_HIT_CRIT);
            assert!((m - 15.25).abs() / 15.25 < 0.05, "per_hit MC mean {m}");
            assert_eq!(
                ev_crit_nova(PER_CAST_CRIT, ANY_CRIT_PROC).proc_counts["any"],
                5
            );
            let m = mc_mean(PER_CAST_CRIT);
            assert!((m - 5.0).abs() / 5.0 < 0.10, "per_cast MC mean {m}");
        }

        // EV/MC agreement in the two regimes the test above does not
        // reach, same plan (cc 0.25, nova 5 hits, 20 casts, per_hit
        // crit sampling, 2000 iterations, seed 20261126):
        //  (a) ICD-bound: per_hit on_crit chance 1 icd 0.5 -> ONE
        //      accumulation of 781/1024 per cast -> EV 15; MC fires at
        //      most once per cast with P = 781/1024 -> mean 15.25.
        //      (Accumulating n times would make EV 20.)
        //  (b) on_non_crit: per_cast chance 1 icd 0 -> weight
        //      1 - 0.25^5 = 1023/1024 -> EV 19; MC mean 20 x 1023/1024
        //      = 19.98.
        #[test]
        fn per_hit_crit_icd_bound_and_on_non_crit_agree_between_ev_and_mc() {
            let mc_mean = |procs: &str, name: &str| {
                mc_json(
                    &crit_plan(),
                    &crit_build_25(),
                    &crit_nova("5", PER_HIT_CRIT, procs),
                    NOVA_ROT,
                    &dummy(20),
                    2_000,
                    20261126,
                )
                .proc_counts[name] as f64
            };
            let icd = r#"{ "hit": { "trigger": "on_crit", "chance": "1",
                "icd": 0.5, "apply_buff": "glow", "rolls": "per_hit" } }"#;
            assert_eq!(ev_crit_nova(PER_HIT_CRIT, icd).proc_counts["hit"], 15);
            let m = mc_mean(icd, "hit");
            assert!((m - 15.25).abs() / 15.25 < 0.05, "icd-bound MC mean {m}");

            let nc = r#"{ "any": { "trigger": "on_non_crit", "chance": "1",
                "icd": 0, "apply_buff": "glow", "rolls": "per_cast" } }"#;
            assert_eq!(ev_crit_nova(PER_HIT_CRIT, nc).proc_counts["any"], 19);
            let m = mc_mean(nc, "any");
            assert!((m - 19.98).abs() / 19.98 < 0.05, "on_non_crit MC mean {m}");
        }

        // Chance above 1: MC's effective per-hit probability is
        // min(chance, 1) x p, so chance 2 behaves as chance 1 -> per cast
        // 1 - 0.75^5 = 781/1024 -> EV 15 over 20 casts. (Clamping the
        // PRODUCT, chance x p = 0.5, would give 1 - 0.5^5 -> 19.)
        #[test]
        fn ev_icd_proc_chance_above_one_matches_mc_under_per_hit() {
            let procs = r#"{ "hit": { "trigger": "on_crit", "chance": "2",
                "icd": 0.5, "apply_buff": "glow", "rolls": "per_hit" } }"#;
            assert_eq!(ev_crit_nova(PER_HIT_CRIT, procs).proc_counts["hit"], 15);
        }

        // --------------------------------------------------------------
        // EV/MC AGREEMENT under per_hit + on_crit (the design invariant
        // — a genuine divergence here would be a design flaw, not a
        // tuning problem): the EV pin above says 20; the pooled MC mean
        // over 2000 iterations must land on it. E[fires] = 20 casts ×
        // P(crit)=0.5 × 5 draws × 0.4 = 20. (Per-iteration σ ≈ 5.7, so
        // the pooled mean's σ ≈ 0.13 — the 10% band is ~15σ wide.)
        // --------------------------------------------------------------
        #[test]
        fn ev_and_mc_agree_under_per_hit_on_crit_regression() {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "cc": 0.5 } }"#).unwrap();
            let simdef_json = nova_simdef(
                "",
                r#"{ "spark": { "trigger": "on_crit", "chance": "0.4",
                                "apply_buff": "glow", "rolls": "per_hit" } }"#,
            );
            let sim_plan = compile_json(&plan, &simdef_json, NOVA_ROT);
            let twenty = dummy(20);

            let ev = run(&plan, &sim_plan, &build, &twenty, Mode::Expected).unwrap();
            assert_eq!(ev.proc_counts["spark"], 20);

            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &twenty,
                Mode::MonteCarlo {
                    iterations: 2_000,
                    seed: 20260729,
                },
            )
            .unwrap();
            let mc_count = mc.proc_counts["spark"] as f64;
            let rel_err = (mc_count - 20.0).abs() / 20.0;
            assert!(
                rel_err < 0.10,
                "mc mean proc count {mc_count} vs ev count 20, relative \
                 error {rel_err} — EV's per-hit crit weight times the hit \
                 count must match MC's one-mask-per-cast expectation"
            );
        }

        // --------------------------------------------------------------
        // EV/MC AGREEMENT in the per_hit ICD-BOUND regime — the I1
        // regression's per-hit sibling, and the pin that justifies the
        // HARD-GATE choice for hits after a mid-cast fire (banking their
        // mass, as the pre-I1 executor did per cast, over-fires exactly
        // like it did then: all 0.6/s of hit mass would fire the moment
        // each ICD cleared, ~30 fires here instead of 20).
        //
        // chance 0.3, hits_per_use 2, icd 2.0, 60 casts (t=1..60), EV
        // hand-worked (h1/h2 = the cast's two hits; a fire arms
        // icd_ready = t+2, gating the NEXT cast but not the one at t+2):
        //   t=1  h1 .3   h2 .6
        //   t=2  h1 .9   h2 1.2 → FIRE (acc .2), ready=4
        //   t=3  gated
        //   t=4  h1 .5   h2 .8
        //   t=5  h1 1.1 → FIRE (acc .1), ready=7; h2 GATED (discarded)
        //   t=6  gated
        //   t=7  h1 .4   h2 .7
        //   t=8  h1 1.0 → FIRE (acc .0), ready=10; h2 GATED
        //        (f64: the accumulated value actually lands at
        //        0.9999999999999998, two ulps shy of 1.0 — THIS
        //        crossing is the one `PROC_FIRE_EPSILON` exists for)
        //   t=9  gated
        //   t=10 h1 .3   h2 .6   — the t=1 state, 9s later
        //   → a 3-fire / 9s cycle: fires at t = 2, 5, 8, 11, …, 59
        //     = 20 fires in 60s.
        // MC mean: an open cast fires w.p. 1−0.7² = 0.51; a fire at t
        // gates t+1 and reopens t+2, so the renewal interval is
        // 1 + Geom(0.51) ≈ 2.96s → ≈20.6 expected fires. Same 15% band
        // as the per-cast I1 regression.
        // --------------------------------------------------------------
        #[test]
        fn ev_procs_match_mc_in_the_per_hit_icd_bound_regime_regression() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef_json = r#"{
              "actions": { "nova": { "cast_time": "1",
                  "damage": { "stats": { "hits_per_use": 2 } } } },
              "buffs": { "glow": { "duration": 0.5 } },
              "procs": { "spark": { "trigger": "on_hit", "chance": "0.3",
                  "icd": 2.0, "apply_buff": "glow", "rolls": "per_hit" } },
              "damage_objective": "hit" }"#;
            let sim_plan = compile_json(&plan, simdef_json, NOVA_ROT);
            let sixty = dummy(60);

            let ev = run(&plan, &sim_plan, &build, &sixty, Mode::Expected).unwrap();
            assert_eq!(ev.actions["nova"].casts, 60);
            assert_eq!(
                ev.proc_counts["spark"], 20,
                "got {:?} — the hand-worked 3-fire/9s cycle above says 20 \
                 (banking gated-hit mass instead would inflate this)",
                ev.proc_counts
            );

            let mc = run(
                &plan,
                &sim_plan,
                &build,
                &sixty,
                Mode::MonteCarlo {
                    iterations: 2_000,
                    seed: 20260728,
                },
            )
            .unwrap();
            let mc_count = mc.proc_counts["spark"] as f64;
            let rel_err = (mc_count - 20.0).abs() / 20.0;
            assert!(
                rel_err < 0.15,
                "mc mean proc count {mc_count} vs ev count 20, relative \
                 error {rel_err} — the per-hit hard gate is what keeps the \
                 two modes agreeing in the ICD-bound regime"
            );
        }

        // --------------------------------------------------------------
        // THE MID-LOOP ICD CASE at icd > 0, hand-worked one level finer
        // than the equality pin: chance 0.6, hits 2, icd 3.0, 8 casts.
        //   t=1  h1 .6   h2 1.2 → FIRE (acc .2), ready=4
        //        (the CROSSING hit's own accumulation is what fired —
        //        `acc -= 1.0` keeps its fraction, nothing is zeroed)
        //   t=2, t=3  gated (acc stays .2)
        //   t=4  h1 .8   h2 1.4 → FIRE (acc .4), ready=7
        //   t=5, t=6  gated
        //   t=7  h1 1.0 → FIRE (acc .0), ready=10; h2 GATED
        //   t=8  gated
        //   → 3 fires, at t = 1, 4, 7.
        // The glow uptime makes the TIMING observable, as in the I1
        // pin: three full 0.5s windows inside 8s → uptime 1.5/8 =
        // 0.1875.
        // --------------------------------------------------------------
        #[test]
        fn a_mid_cast_fire_arms_the_icd_against_the_casts_remaining_hits() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef_json = r#"{
              "actions": { "nova": { "cast_time": "1",
                  "damage": { "stats": { "hits_per_use": 2 } } } },
              "buffs": { "glow": { "duration": 0.5 } },
              "procs": { "spark": { "trigger": "on_hit", "chance": "0.6",
                  "icd": 3.0, "apply_buff": "glow", "rolls": "per_hit" } },
              "damage_objective": "hit" }"#;
            let report = ev_json(&plan, &build, simdef_json, NOVA_ROT, &dummy(8));
            assert_eq!(
                report.proc_counts["spark"], 3,
                "got {:?} — want fires at t=1, 4, 7",
                report.proc_counts
            );
            assert!(
                close(report.buffs["glow"].uptime, 0.1875),
                "got {} — three full 0.5s windows in 8s (a shifted fire \
                 timeline would move this)",
                report.buffs["glow"].uptime
            );
        }

        // --------------------------------------------------------------
        // CHANCE IS EVALUATED ONCE PER PROC PER CAST — the designed
        // rule (one measured world per cast, P8c: a fire mid-cast is
        // not visible to its own sibling hits' chance), pinned where it
        // DISCRIMINATES: icd 0, the proc's own effect feeding its own
        // chance expression. chance "0.4 + buff.glow * 0.6", hits 5,
        // glow duration 0.5 (expired again by the next cast, 1s later),
        // 3 casts. Once-per-cast, every cast identical (starts acc ≈ 0,
        // glow down → chance 0.4):
        //   h1 .4  h2 .8  h3 1.2 → FIRE (.2)  h4 .6  h5 1.0 → FIRE (.0)
        //   → 2 fires/cast × 3 casts = 6.
        // Re-evaluating per hit instead would read glow=1 from h4 on
        // (chance 1.0): h4 → .2+1.0 = 1.2 FIRE (.2), h5 → 1.2 FIRE (.2)
        // — THREE fires on cast 1 alone, and 10 across the three casts
        // (3/4/3 — the carried .2 lets cast 2's h2 cross early; the M3
        // mutation contrast measured exactly 10). The 6 is the
        // once-per-cast signature.
        // --------------------------------------------------------------
        #[test]
        fn chance_is_evaluated_once_per_cast_not_once_per_hit() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef_json = nova_simdef(
                "",
                r#"{ "spark": { "trigger": "on_hit",
                                "chance": "0.4 + buff.glow * 0.6",
                                "apply_buff": "glow", "rolls": "per_hit" } }"#,
            );
            let report = ev_json(&plan, &build, &simdef_json, NOVA_ROT, &dummy(3));
            assert_eq!(report.actions["nova"].casts, 3);
            assert_eq!(
                report.proc_counts["spark"], 6,
                "got {:?} — 2 fires per cast at the once-per-cast chance 0.4; \
                 more means a mid-cast fire leaked into its siblings' chance",
                report.proc_counts
            );
        }

        // --------------------------------------------------------------
        // SCOPE: an `on_cast` proc's event is the CAST, not a hit — it
        // rolls once per cast under either policy (the instant-cast ×
        // `measure` precedent: documented behavior, not an error), and a
        // utility cast (no damage) presents no on_hit roll under either
        // policy. One run, defaults per_hit, both procs at chance 0.2 /
        // icd 0 so a per-hit reading would be LOUD. The 1s `shout`
        // (utility, cooldown 2, first priority) and the 5-hit `nova`
        // alternate — shout completes at t=1,3,…,19 (10 casts), nova at
        // t=2,4,…,20 (10 casts; the t=20 horizon completion counts):
        //   `on_every_cast` (on_cast, unfiltered): 20 completions ×
        //     0.2/CAST → crossings at completions 5/10/15/20 → 4 fires
        //     (nova's 5 hits leaking in would add +1.0 per nova cast)
        //   `never` (on_hit, filtered to `shout`): 0 fires — shout
        //     casts produce NO hit event at all, per_hit or not.
        // --------------------------------------------------------------
        #[test]
        fn on_cast_rolls_per_cast_and_utility_casts_present_no_hit_roll_under_per_hit() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef_json = r#"{
              "defaults": { "proc_rolls": "per_hit" },
              "actions": {
                "nova":  { "cast_time": "1",
                           "damage": { "stats": { "hits_per_use": 5 } } },
                "shout": { "cast_time": "1", "cooldown": 2.0 }
              },
              "buffs": { "glow": { "duration": 0.5 } },
              "procs": {
                "on_every_cast": { "trigger": "on_cast", "chance": "0.2",
                                   "apply_buff": "glow" },
                "never": { "trigger": "on_hit", "chance": "0.2",
                           "actions": ["shout"], "apply_buff": "glow" }
              },
              "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "shout" },
                                      { "action": "nova" } ] }"#;
            let report = ev_json(&plan, &build, simdef_json, rot, &dummy(20));
            assert_eq!(report.actions["shout"].casts, 10);
            assert_eq!(report.actions["nova"].casts, 10);
            assert_eq!(
                report.proc_counts["on_every_cast"], 4,
                "got {:?} — on_cast is cast-shaped under per_hit too: \
                 acc += 0.2 per CAST, crossings at completions 5/10/15/20",
                report.proc_counts
            );
            assert_eq!(
                report.proc_counts["never"], 0,
                "got {:?} — a utility cast presents no hit event under \
                 either policy",
                report.proc_counts
            );
        }

        // --------------------------------------------------------------
        // FAIL-CLOSED: per_hit rolls a literal count, so a fractional
        // measured `hits_per_use` (2.5 — a legal EV averaging device
        // under per_cast) is a positioned run error naming the proc,
        // the action, and the value. The same config under per_cast
        // runs fine (the roll is hits-blind).
        // --------------------------------------------------------------
        #[test]
        fn a_fractional_hits_per_use_fails_closed_under_per_hit_only() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef = |rolls: &str| {
                format!(
                    r#"{{ "actions": {{ "nova": {{ "cast_time": "1",
                             "damage": {{ "stats": {{ "hits_per_use": 2.5 }} }} }} }},
                         "buffs": {{ "glow": {{ "duration": 0.5 }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "0.2",
                             "apply_buff": "glow"{rolls} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let five = dummy(5);

            let ok = ev_json(&plan, &build, &simdef(""), NOVA_ROT, &five);
            assert_eq!(ok.actions["nova"].casts, 5, "per_cast is hits-blind");

            let sim_plan = compile_json(&plan, &simdef(r#", "rolls": "per_hit""#), NOVA_ROT);
            let err = run(&plan, &sim_plan, &build, &five, Mode::Expected).unwrap_err();
            for needle in ["spark", "nova", "2.5", "per_hit"] {
                assert!(
                    err.what.contains(needle),
                    "error must name `{needle}`: {}",
                    err.what
                );
            }
        }

        // --------------------------------------------------------------
        // THE ZERO-HITS ASYMMETRY, pinned: `hits_per_use: 0` is a whole
        // number, so under per_hit a damaging cast presents ZERO rolls
        // (no hits, no hit events) — while the hits-blind per_cast
        // still presents its one roll per cast. chance 1 / icd 0 makes
        // the asymmetry loud: 5 casts → per_cast 5 fires, per_hit 0.
        // (The damage total is 0 either way — hits multiplies it — so
        // only the roll count separates the two readings.)
        // --------------------------------------------------------------
        #[test]
        fn zero_measured_hits_present_no_roll_under_per_hit_but_one_under_per_cast() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef = |rolls: &str| {
                format!(
                    r#"{{ "actions": {{ "nova": {{ "cast_time": "1",
                             "damage": {{ "stats": {{ "hits_per_use": 0 }} }} }} }},
                         "buffs": {{ "glow": {{ "duration": 0.5 }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "1",
                             "apply_buff": "glow"{rolls} }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let five = dummy(5);

            let per_cast = ev_json(&plan, &build, &simdef(""), NOVA_ROT, &five);
            assert_eq!(per_cast.actions["nova"].casts, 5);
            assert!(close(per_cast.total.total_damage, 0.0));
            assert_eq!(
                per_cast.proc_counts["spark"], 5,
                "got {:?} — per_cast is hits-blind: one certain roll per \
                 cast, zero hits or not",
                per_cast.proc_counts
            );

            let per_hit = ev_json(
                &plan,
                &build,
                &simdef(r#", "rolls": "per_hit""#),
                NOVA_ROT,
                &five,
            );
            assert_eq!(
                per_hit.proc_counts["spark"], 0,
                "got {:?} — zero measured hits present zero per-hit rolls",
                per_hit.proc_counts
            );
        }

        // --------------------------------------------------------------
        // THE ROLL-COUNT CAP, golden-tested: `PER_HIT_ROLL_LIMIT`
        // (10,000) is the third fail-closed constant on this path — one
        // config line (`hits_per_use: 1e12`) must not hang the run loop
        // (an engine consumers run as WASM in a browser tab). At the
        // limit exactly the run proceeds (10,000 is a legal, absurd,
        // finite count — chance 0 keeps the fixture instantaneous); one
        // above it is a positioned error naming the proc, the action,
        // the value, and the limit. The cap also closes the two
        // large-float edges documented on the constant (≥2^53 trivially
        // integral; `as u64` saturation) — any such value fails HERE
        // first.
        // --------------------------------------------------------------
        #[test]
        fn a_hits_count_above_the_per_hit_roll_limit_fails_closed() {
            let plan = minimal_plan();
            let build = minimal_build();
            let simdef = |hits: &str| {
                format!(
                    r#"{{ "actions": {{ "nova": {{ "cast_time": "1",
                             "damage": {{ "stats": {{ "hits_per_use": {hits} }} }} }} }},
                         "buffs": {{ "glow": {{ "duration": 0.5 }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "0",
                             "apply_buff": "glow", "rolls": "per_hit" }} }},
                         "damage_objective": "hit" }}"#
                )
            };
            let one = dummy(1);

            let at_limit = ev_json(&plan, &build, &simdef("10000"), NOVA_ROT, &one);
            assert_eq!(
                at_limit.actions["nova"].casts, 1,
                "hits == the limit exactly must still run (the error is > only)"
            );
            assert_eq!(at_limit.proc_counts["spark"], 0);

            let sim_plan = compile_json(&plan, &simdef("10001"), NOVA_ROT);
            let err = run(&plan, &sim_plan, &build, &one, Mode::Expected).unwrap_err();
            for needle in ["spark", "nova", "10001", "capped at 10000"] {
                assert!(
                    err.what.contains(needle),
                    "error must name `{needle}`: {}",
                    err.what
                );
            }

            // The documented large-float edges land on the SAME error:
            // 1e300 is trivially integral (the whole-number test cannot
            // object) and would saturate `as u64` — the cap fails it
            // closed first.
            let sim_plan = compile_json(&plan, &simdef("1e300"), NOVA_ROT);
            let err = run(&plan, &sim_plan, &build, &one, Mode::Expected).unwrap_err();
            assert!(err.what.contains("capped at 10000"), "got: {}", err.what);
        }
    }

    // ==================================================================
    // P8f — coverage debt: `refresh` + a LIVE `tick_objective`, the
    // 0.2.0 DEFAULT DoT shape (a bare-name `tick_objective` on a
    // default-policy buff), which until this module had zero behavioral
    // coverage — every live-tick pin ran under `add_independent`, and
    // every `refresh` tick pin ran snapshotted. These close the
    // remaining `(reapply policy × tick mode)` cell the 0.3.0 release
    // review counted open, in BOTH modes.
    // ==================================================================
    mod live_dot {
        use super::*;

        // ------------------------------------------------------------------
        // The shared fixture, hand-traced once here.
        //
        //   plan    `hit = dmg`, `dot = dmg * 0.5 * boost * event_factors`
        //           (branched). The `crit` event (chance 0.5, factor 1.5)
        //           makes the dot objective BRANCH-BLENDED:
        //             blend = 0.5 × 1.5 + 0.5 × 1 = 1.25
        //           so a live rate is NOT a plain product of build stats —
        //           which is what lets the Monte Carlo test below
        //           discriminate "EV-blended in both modes" from "sampled
        //           in MC mode". `boost` is a `product` bucket only the
        //           dot stage reads, the handle a mid-window buff uses to
        //           move the rate.
        //   build   `dmg = 100` → R = 100 × 0.5 × 1 × 1.25 = 62.5/s at
        //           boost 1, and 2R = 125/s once `empower` doubles boost.
        //   venom   the utility applier: cast_time 0, cooldown 10, no
        //           damage, `apply_buff: ["venom_dot"]`.
        //   venom_dot  duration 4, max_stacks 1, on_reapply REFRESH (both
        //           serde defaults — this is the point), live tick `dot`.
        //
        // Cadence (the `expr_cooldown_fixture` shape, hand-worked there):
        // `venom` instant-casts at t=0, the decision loop schedules a wake
        // at its cooldown-ready t=10, it recasts at t=10, and the t=20
        // wake lands ON `duration` where no new cast begins. Windows
        // [0,4) ∪ [10,14) — 8 live seconds over 20 → uptime 0.4.
        // ------------------------------------------------------------------
        fn branched_dot_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "buckets": { "boost": { "fold": "product" } },
                     "events": { "crit": { "chance": "0.5", "factor": "1.5" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg" },
                                   { "name": "dot",
                                     "expr": "dmg * 0.5 * boost * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        fn branched_dot_build() -> BuildState {
            serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap()
        }

        /// The utility-applier fixture above. `tick` is parameterized so
        /// the refold test can run the SAME layout live and snapshotted.
        fn venom_simdef(tick: TickObjective) -> SimDef {
            let mut actions = BTreeMap::new();
            actions.insert(
                "venom".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("0".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(10.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: vec!["venom_dot".to_string()],
                    effects: Vec::new(),
                },
            );
            let mut buffs = BTreeMap::new();
            buffs.insert(
                "venom_dot".to_string(),
                BuffDef {
                    extra: Default::default(),
                    ev_uptime: Default::default(),
                    bank: None,
                    gather: None,
                    periodic: None,
                    duration: NumOrExpr::Num(4.0),
                    max_stacks: 1,
                    on_reapply: ReapplyPolicy::Refresh,
                    contributions: Vec::new(),
                    conditions: BTreeMap::new(),
                    tick_objective: Some(tick),
                },
            );
            SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs,
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            }
        }

        fn venom_rotation() -> Rotation {
            Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "venom".into(),
                    when: None,
                }],
            }
        }

        // ------------------------------------------------------------------
        // The 0.2.0 default DoT shape, pinned: `refresh` + live tick.
        //
        //   windows  [0,4) ∪ [10,14)  =  8 live seconds
        //   rate     R = 62.5/s (branch-blended — see the fixture header)
        //   total    8 × 62.5 = 500,  dps 25,  uptime = avg_stacks = 0.4
        //
        // The wrong numbers this discriminates: 400 (the no-crit branch
        // only — blending lost), 600 (the crit branch only), 1250 (the
        // tick never stopped at expiry: 20 × 62.5), 250 (only one window
        // — the cooldown recast dropped).
        // ------------------------------------------------------------------
        #[test]
        fn refresh_with_a_live_tick_accrues_the_blended_rate_over_both_windows() {
            let plan = branched_dot_plan();
            let build = branched_dot_build();
            let simdef = venom_simdef(TickObjective::live("dot"));
            let sim_plan = sim_compile(&plan, &simdef, &venom_rotation()).unwrap();

            let report = run(
                &plan,
                &sim_plan,
                &build,
                &twenty_second_dummy(),
                Mode::Expected,
            )
            .unwrap();

            assert_eq!(report.actions["venom"].casts, 2, "casts at t=0 and t=10");
            assert!(
                close(report.total.total_damage, 500.0),
                "DoT total: got {} — want 8s × R=62.5 = 500 (400/600 would \
                 mean one crit branch instead of the blend; 1250 that the \
                 tick outlived its window)",
                report.total.total_damage
            );
            assert!(
                close(report.total.dps, 25.0),
                "dps: got {} — want 500/20",
                report.total.dps
            );
            assert!(
                close(report.buffs["venom_dot"].uptime, 0.4),
                "uptime: got {} — want 8/20",
                report.buffs["venom_dot"].uptime
            );
            assert!(
                close(report.buffs["venom_dot"].avg_stacks, 0.4),
                "avg_stacks: got {} — a one-instance refresh buff's count \
                 IS its uptime",
                report.buffs["venom_dot"].avg_stacks
            );
        }

        // ------------------------------------------------------------------
        // A live tick under Monte Carlo — the first live-tick coverage in
        // that mode at all. Two claims, each exact:
        //
        //   1. SAME-SEED DETERMINISM: two runs at one seed are
        //      byte-identical, whole report.
        //   2. EXACT EQUALITY WITH EV: a tick rate is branch-blended in
        //      BOTH modes (`eval_objective` calls `evaluate_phase`, never
        //      `evaluate_phase_sampled`), so MC's total is EV's 500.0 to
        //      the bit — NOT a tolerance band. The fixture's crit branch
        //      is what makes this non-vacuous: a sampled rate would read
        //      50 or 75 per refold, and pooled means over 8 iterations
        //      would sit off 500 for this seed. The equality IS the pin.
        //
        // (Nothing else here draws: the utility cast has no damage and
        // there are no procs, so a difference between the modes could
        // ONLY come from the tick path.)
        //
        // This is the UNSAMPLED tick. A tick that opts into sampling
        // (`TickObjective::sample`) still reads this blended rate, and
        // reweights each interval of it with a draw from its own stream —
        // pinned in `tests/sampled_tick.rs`.
        // ------------------------------------------------------------------
        #[test]
        fn a_live_tick_under_monte_carlo_is_deterministic_and_equals_ev_exactly() {
            let plan = branched_dot_plan();
            let build = branched_dot_build();
            let simdef = venom_simdef(TickObjective::live("dot"));
            let sim_plan = sim_compile(&plan, &simdef, &venom_rotation()).unwrap();
            let dummy = twenty_second_dummy();

            let ev = run(&plan, &sim_plan, &build, &dummy, Mode::Expected).unwrap();
            let mc = |seed: u64| {
                run(
                    &plan,
                    &sim_plan,
                    &build,
                    &dummy,
                    Mode::MonteCarlo {
                        iterations: 8,
                        seed,
                    },
                )
                .unwrap()
            };

            let a = mc(7);
            let b = mc(7);
            assert_eq!(
                format!("{a:?}"),
                format!("{b:?}"),
                "same seed must reproduce the whole report byte for byte"
            );

            assert_eq!(
                a.total.total_damage, ev.total.total_damage,
                "MC total must equal EV EXACTLY — a live rate is \
                 branch-blended in both modes, never sampled"
            );
            assert_eq!(a.total.dps, ev.total.dps, "and so must dps");
            assert!(
                close(a.total.total_damage, 500.0),
                "and both must be the hand-worked 500: got {}",
                a.total.total_damage
            );
            assert!(
                close(a.buffs["venom_dot"].uptime, 0.4),
                "MC uptime: got {}",
                a.buffs["venom_dot"].uptime
            );
        }

        // ------------------------------------------------------------------
        // A LIVE rate moves when a MID-WINDOW buff refolds the world; a
        // snapshot rate refuses. Run on the SAME layout under the SAME
        // `refresh` policy, this discriminates live from snapshot INSIDE
        // the policy — the cell's own contrast, not a borrowed one.
        //
        // Added to the fixture: a zero-damage 1s `filler` (completions
        // t=1…20) and an `empower_proc` (`chance: "time == 2"`, icd 0)
        // applying `empower` (+100 into the `product` bucket `boost`,
        // duration 100) — so the dot objective DOUBLES at t=2, strictly
        // inside venom_dot's first [0,4) window.
        //
        //   LIVE      [0,2)@62.5 + [2,4)@125 + [10,14)@125
        //             = 125 + 250 + 500                       =  875
        //   SNAPSHOT  [0,4)@62.5 (captured at t=0, immune)    =  250
        //             + [10,14)@125 (refresh RE-CAPTURES)     =  500
        //                                                     =  750
        //
        // The difference is exactly the mid-window doubling on [2,4):
        // 2 × 62.5 = 125. Both totals are pinned — either alone could be
        // produced by a fixture that never moved the rate — and so is
        // the 125 gap. The cadence must NOT move: uptime 0.4 both ways.
        // ------------------------------------------------------------------
        #[test]
        fn a_mid_window_refold_moves_a_live_rate_and_not_a_snapshot_one_under_refresh() {
            let plan = branched_dot_plan();
            let build = branched_dot_build();
            let run_with = |tick: TickObjective| {
                let mut simdef = venom_simdef(tick);
                let mut filler_stats = BTreeMap::new();
                filler_stats.insert("dmg".to_string(), NumOrExpr::Num(0.0));
                simdef.actions.insert(
                    "filler".to_string(),
                    ActionDef {
                        gcd: None,
                        crit_rolls: None,
                        travel: None,
                        free_cast_procs: false,
                        extra: Default::default(),
                        measure: None,
                        cast_time: Some("1".into()),
                        segments: Vec::new(),
                        cooldown: NumOrExpr::Num(0.0),
                        cost: BTreeMap::new(),
                        gain: BTreeMap::new(),
                        damage: Some(ActionDamage {
                            extra: Default::default(),
                            stats: filler_stats,
                        }),
                        apply_buff: Vec::new(),
                        effects: Vec::new(),
                    },
                );
                simdef.buffs.insert(
                    "empower".to_string(),
                    BuffDef {
                        extra: Default::default(),
                        ev_uptime: Default::default(),
                        duration: NumOrExpr::Num(100.0),
                        contributions: vec![Contribution {
                            bucket: "boost".into(),
                            value: 100.0,
                            event: None,
                            condition: None,
                        }],
                        ..BuffDef::default()
                    },
                );
                simdef.procs.insert(
                    "empower_proc".to_string(),
                    ProcDef {
                        extra: Default::default(),
                        rolls: None,
                        seen: None,
                        trigger: Trigger::OnCast,
                        chance: "time == 2".into(),
                        icd: 0.0,
                        apply_buff: Some("empower".into()),
                        effects: Vec::new(),
                        cast_action: None,
                        actions: None,
                    },
                );
                let rotation = Rotation {
                    extra: Default::default(),
                    rules: vec![
                        Rule {
                            interrupt: None,
                            interrupt_if: None,
                            interrupt_immediate: false,
                            while_casting: false,
                            extra: Default::default(),
                            action: "venom".into(),
                            when: None,
                        },
                        Rule {
                            interrupt: None,
                            interrupt_if: None,
                            interrupt_immediate: false,
                            while_casting: false,
                            extra: Default::default(),
                            action: "filler".into(),
                            when: None,
                        },
                    ],
                };
                let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
                let report = run(
                    &plan,
                    &sim_plan,
                    &build,
                    &twenty_second_dummy(),
                    Mode::Expected,
                )
                .unwrap();
                assert!(
                    close(report.actions["filler"].damage, 0.0),
                    "the filler's hit damage must be 0 so the total is the \
                     DoT alone — got {}",
                    report.actions["filler"].damage
                );
                report
            };

            let live = run_with(TickObjective::live("dot"));
            let snap = run_with(TickObjective::snapshot("dot"));

            assert!(
                close(live.total.total_damage, 875.0),
                "live total: got {} — want 125 + 250 + 500 = 875 (750 would \
                 mean the live rate stopped being re-evaluated mid-window)",
                live.total.total_damage
            );
            assert!(
                close(snap.total.total_damage, 750.0),
                "snapshot total: got {} — want 250 + 500 = 750 (875 would \
                 mean the t=0 instance was retroactively doubled)",
                snap.total.total_damage
            );
            assert!(
                close(live.total.total_damage - snap.total.total_damage, 125.0),
                "the gap must be exactly the [2,4) mid-window doubling: \
                 2s × 62.5 = 125"
            );
            assert!(
                close(live.buffs["venom_dot"].uptime, 0.4)
                    && close(snap.buffs["venom_dot"].uptime, 0.4),
                "the tick mode must not move the cadence: {} vs {}",
                live.buffs["venom_dot"].uptime,
                snap.buffs["venom_dot"].uptime
            );
        }
    }

    // ==================================================================
    // P8a follow-up — the ZERO-EVALUATION hole (spec-review probe): a
    // utility-only rotation completes without a single `Plan`
    // evaluation, so the per-evaluation validation in
    // `validate_and_resolve_build_for_phase` never runs, and a
    // non-finite build came back `Ok(dps = 0)` SILENTLY — while Level-1
    // `evaluate` on the SAME build fails closed. Meanwhile the NaN
    // flowed through `write_stat_condition_slots` into rule gates and
    // resource regen. The fix: `run` validates the build's stats and
    // contribution values, and each phase's stat overrides, ONCE at
    // entry — before the event loop, on every route.
    // ==================================================================
    mod run_entry_validation {
        use super::*;

        /// One utility action (no `damage`), spammed — the executor
        /// never queries the `Plan`, which is exactly the route that
        /// dodged every per-evaluation check.
        fn utility_only() -> (Plan, SimPlan) {
            let plan = minimal_plan();
            let mut actions = BTreeMap::new();
            actions.insert(
                "shout".to_string(),
                ActionDef {
                    gcd: None,
                    crit_rolls: None,
                    travel: None,
                    free_cast_procs: false,
                    extra: Default::default(),
                    measure: None,
                    cast_time: Some("1".into()),
                    segments: Vec::new(),
                    cooldown: NumOrExpr::Num(0.0),
                    cost: BTreeMap::new(),
                    gain: BTreeMap::new(),
                    damage: None,
                    apply_buff: Vec::new(),
                    effects: Vec::new(),
                },
            );
            let simdef = SimDef {
                swings: Default::default(),
                extra: Default::default(),
                defaults: Default::default(),
                resources: BTreeMap::new(),
                actions,
                buffs: BTreeMap::new(),
                procs: BTreeMap::new(),
                damage_objective: "hit".into(),
            };
            let rotation = Rotation {
                extra: Default::default(),
                rules: vec![Rule {
                    interrupt: None,
                    interrupt_if: None,
                    interrupt_immediate: false,
                    while_casting: false,
                    extra: Default::default(),
                    action: "shout".into(),
                    when: None,
                }],
            };
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            (plan, sim_plan)
        }

        fn five_seconds() -> Scenario {
            serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 5 } ] }"#).unwrap()
        }

        #[test]
        fn a_non_finite_build_stat_is_rejected_at_run_entry_with_zero_evaluations() {
            let (plan, sim_plan) = utility_only();
            let mut build = minimal_build();
            build.stats.insert("dmg".into(), f64::NAN);
            let err = run(&plan, &sim_plan, &build, &five_seconds(), Mode::Expected).expect_err(
                "a NaN build stat must fail closed even when no cast ever \
                 evaluates the Plan",
            );
            assert!(
                err.what.contains("build stat `dmg` must be finite"),
                "got: {}",
                err.what
            );
        }

        #[test]
        fn a_non_finite_contribution_value_is_rejected_at_run_entry_too() {
            let (plan, sim_plan) = utility_only();
            let mut build = minimal_build();
            build.contributions.push(crate::build::Contribution {
                bucket: "nope".into(),
                value: f64::INFINITY,
                event: None,
                condition: None,
            });
            let err = run(&plan, &sim_plan, &build, &five_seconds(), Mode::Expected).unwrap_err();
            assert!(
                err.what
                    .contains("contribution value into bucket `nope` must be finite"),
                "got: {}",
                err.what
            );
        }

        #[test]
        fn a_non_finite_phase_stat_override_is_rejected_at_run_entry_too() {
            let (plan, sim_plan) = utility_only();
            let mut scenario = five_seconds();
            scenario.phases[0].stats.insert("dmg".into(), f64::NAN);
            let err = run(
                &plan,
                &sim_plan,
                &minimal_build(),
                &scenario,
                Mode::Expected,
            )
            .unwrap_err();
            assert!(
                err.what.contains("phase `p` stat `dmg` must be finite"),
                "got: {}",
                err.what
            );
        }

        // The finite path through the same fixture still runs to
        // completion — the entry walk rejects non-finite VALUES, nothing
        // else. (Cadence: cast_time 1, no damage → 5 casts, 0 damage.)
        #[test]
        fn a_finite_utility_only_rotation_still_completes() {
            let (plan, sim_plan) = utility_only();
            let report = run(
                &plan,
                &sim_plan,
                &minimal_build(),
                &five_seconds(),
                Mode::Expected,
            )
            .unwrap();
            assert_eq!(report.actions["shout"].casts, 5);
            assert_eq!(report.total.total_damage, 0.0);
        }
    }

    // ------------------------------------------------------------------
    // Slice 4 (#33) — executing segments. The shared fixture (plan
    // "Shared test fixture"): `hit = dmg × (1 + bonus/100) ×
    // event_factors`, build `dmg 0, cc 0` (P(crit) = 0, so EV is
    // deterministic unless a test sets `cc`), `slam` = segments
    // `[0.5 s → dmg 100, 0.75 s → dmg 300]` (1.25 s per cast, dyadic),
    // buff `fury` = `bonus +50`, `on_reapply: refresh`.
    // ------------------------------------------------------------------
    mod segments {
        use super::*;
        use crate::scenario::Scenario;

        fn seg_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "cc"],
                     "buckets": { "bonus": { "fold": "sum" } },
                     "events": { "crit": { "chance": "cc", "factor": "1.5" } },
                     "pipeline": [ { "name": "hit",
                                     "expr": "dmg * (1 + bonus / 100) * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        fn seg_build(cc: f64) -> BuildState {
            serde_json::from_str(&format!(r#"{{ "stats": {{ "dmg": 0.0, "cc": {cc} }} }}"#))
                .unwrap()
        }

        fn fight(weight: f64) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {weight} }} ] }}"#
            ))
            .unwrap()
        }

        /// The fixture's `slam` segments, verbatim.
        const SLAM: &str = r#"[ { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                                { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ]"#;
        const ROT: &str = r#"{ "rules": [ { "action": "slam" } ] }"#;

        /// A simdef with `slam` = `slam_json` (the whole action object),
        /// `fury` at `fury_duration`, a 0.1 s `blip` for procs to apply,
        /// and `rest` spliced in as further top-level fields (each with a
        /// trailing comma).
        fn simdef(slam_json: &str, fury_duration: f64, rest: &str) -> String {
            format!(
                r#"{{ {rest}
                     "actions": {{ "slam": {slam_json} }},
                     "buffs": {{
                       "fury": {{ "duration": {fury_duration}, "on_reapply": "refresh",
                                  "contributions": [ {{ "bucket": "bonus", "value": 50.0 }} ] }},
                       "blip": {{ "duration": 0.1 }} }},
                     "damage_objective": "hit" }}"#
            )
        }

        fn try_run(
            simdef_json: &str,
            build: &BuildState,
            weight: f64,
            mode: Mode,
        ) -> Result<SimReport, PlanError> {
            let plan = seg_plan();
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation = serde_json::from_str(ROT).unwrap();
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            run(&plan, &sim_plan, build, &fight(weight), mode)
        }

        fn ev(simdef_json: &str, weight: f64) -> SimReport {
            try_run(simdef_json, &seg_build(0.0), weight, Mode::Expected).unwrap()
        }

        fn slam_with(extra: &str) -> String {
            format!(r#"{{ {extra} "segments": {SLAM} }}"#)
        }

        // --------------------------------------------------------------
        // slam over weight 5: casts begin 0, 1.25, 2.5, 3.75; segment 0
        // lands 0.5/1.75/3.0/4.25, segment 1 lands 1.25/2.5/3.75/5.0
        // (5.0 = the horizon, drained like a completion)
        //   → 4 × (100 + 300) = 1600, casts 4.
        // Weight 4.75: cast 4's segment 0 lands 4.25, its segment 1 (5.0)
        // never does → 3 × 400 + 100 = 1300, casts 4 (counted at the
        // first landing).
        // Contrast: the unsegmented `cast_time 1.25, dmg 400` at 4.75
        // completes 1.25/2.5/3.75 only → 3 casts, 1200.
        // --------------------------------------------------------------
        #[test]
        fn a_segmented_cast_credits_each_landed_segment() {
            let five = ev(&simdef(&slam_with(""), 10.0, ""), 5.0);
            assert_eq!(five.actions["slam"].casts, 4);
            assert!(
                close(five.total.total_damage, 1600.0),
                "got {}",
                five.total.total_damage
            );

            let cut = ev(&simdef(&slam_with(""), 10.0, ""), 4.75);
            assert_eq!(cut.actions["slam"].casts, 4);
            assert!(
                close(cut.total.total_damage, 1300.0),
                "got {}",
                cut.total.total_damage
            );

            let whole = ev(
                &simdef(
                    r#"{ "cast_time": "1.25", "damage": { "stats": { "dmg": 400 } } }"#,
                    10.0,
                    "",
                ),
                4.75,
            );
            assert_eq!(whole.actions["slam"].casts, 3);
            assert!(
                close(whole.total.total_damage, 1200.0),
                "got {}",
                whole.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // One segment `{1.25, dmg 400}` vs the unsegmented `{cast_time
        // 1.25, dmg 400}`, build cc 0.25, an on_cast and an on_hit proc
        // (chance 0.5, each applying the 0.1 s `blip`): the serialized
        // reports are EQUAL, EV and MC (50 iterations, seed 3), weight 10
        // — the landing order collapses to `complete_cast`'s when first
        // == last, down to the seq and the RNG draws.
        // --------------------------------------------------------------
        #[test]
        fn a_one_segment_action_is_identical_to_its_unsegmented_twin() {
            let procs = r#""procs": {
                 "pc": { "trigger": "on_cast", "chance": "0.5", "apply_buff": "blip" },
                 "ph": { "trigger": "on_hit", "chance": "0.5", "apply_buff": "blip" } },"#;
            let one = simdef(
                r#"{ "segments": [ { "duration": 1.25, "damage": { "stats": { "dmg": 400 } } } ] }"#,
                10.0,
                procs,
            );
            let twin = simdef(
                r#"{ "cast_time": "1.25", "damage": { "stats": { "dmg": 400 } } }"#,
                10.0,
                procs,
            );
            let b = seg_build(0.25);
            for mode in [
                Mode::Expected,
                Mode::MonteCarlo {
                    iterations: 50,
                    seed: 3,
                },
            ] {
                let a = try_run(&one, &b, 10.0, mode).unwrap();
                let t = try_run(&twin, &b, 10.0, mode).unwrap();
                assert!(a.total.total_damage > 0.0);
                assert_eq!(
                    serde_json::to_string(&a).unwrap(),
                    serde_json::to_string(&t).unwrap(),
                    "{mode:?}"
                );
            }
        }

        // --------------------------------------------------------------
        // Segment 0 effects `[apply_buff fury]` (duration 10), weight 5:
        //   cast 1: seg 0 measures BEFORE its own effect → 100, seg 1
        //     sees fury → 300 × 1.5 = 450;
        //   casts 2–4: fury live throughout → 150 + 450 = 600
        //   → 550 + 3 × 600 = 2350.
        // Contrast: the same effect at ACTION level runs at the LAST
        // landing → cast 1 = 400, then 3 × 600 → 2200.
        // --------------------------------------------------------------
        #[test]
        fn a_buff_applied_by_one_segment_reaches_the_next() {
            let seg_fx = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } },
                   "effects": [ { "apply_buff": "fury" } ] },
                 { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let r = ev(&simdef(seg_fx, 10.0, ""), 5.0);
            assert!(
                close(r.total.total_damage, 2350.0),
                "got {}",
                r.total.total_damage
            );

            let action_fx = slam_with(r#""effects": [ { "apply_buff": "fury" } ],"#);
            let r = ev(&simdef(&action_fx, 10.0, ""), 5.0);
            assert!(
                close(r.total.total_damage, 2200.0),
                "got {}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // An on_cast and an on_hit proc (rolls per_cast), chance 1, icd
        // 0, each applying the 0.1 s `blip`; weight 5 (4 casts, all 8
        // landings inside the horizon):
        //   slam → on_cast 4 (once per cast, at the first landing),
        //          on_hit 8 (once per DAMAGING segment).
        //   Wind-up variant (seg 0 has no damage) → on_cast 4, on_hit 4.
        // --------------------------------------------------------------
        #[test]
        fn on_cast_rolls_once_per_cast_and_per_cast_hit_procs_once_per_damaging_segment() {
            let procs = r#""procs": {
                 "pc": { "trigger": "on_cast", "chance": "1", "icd": 0.0,
                         "rolls": "per_cast", "apply_buff": "blip" },
                 "ph": { "trigger": "on_hit", "chance": "1", "icd": 0.0,
                         "rolls": "per_cast", "apply_buff": "blip" } },"#;
            let r = ev(&simdef(&slam_with(""), 10.0, procs), 5.0);
            assert_eq!(r.proc_counts["pc"], 4, "{:?}", r.proc_counts);
            assert_eq!(r.proc_counts["ph"], 8, "{:?}", r.proc_counts);

            let windup = r#"{ "segments": [ { "duration": 0.5 },
                 { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let r = ev(&simdef(windup, 10.0, procs), 5.0);
            assert_eq!(r.proc_counts["pc"], 4, "{:?}", r.proc_counts);
            assert_eq!(r.proc_counts["ph"], 4, "{:?}", r.proc_counts);
        }

        // --------------------------------------------------------------
        // fury (duration 0.75) applied by seg 0 at 0.5 expires at 1.25 —
        // exactly seg 1's landing; weight 1.25 (that landing is the
        // drained horizon). The expiry is scheduled during seg 0's
        // effects, the landing after its proc rolls, so the expiry holds
        // the lower seq:
        //   scheduled → expiry first → seg 1 = 300 → total 400;
        //   completions_first → the landing (class 0) first → 450 → 550.
        // --------------------------------------------------------------
        #[test]
        fn a_segment_landing_coincident_with_a_buff_expiry_follows_event_order() {
            let seg_fx = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } },
                   "effects": [ { "apply_buff": "fury" } ] },
                 { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let r = ev(&simdef(seg_fx, 0.75, ""), 1.25);
            assert!(
                close(r.total.total_damage, 400.0),
                "scheduled: got {}",
                r.total.total_damage
            );
            let r = ev(
                &simdef(
                    seg_fx,
                    0.75,
                    r#""defaults": { "event_order": "completions_first" },"#,
                ),
                1.25,
            );
            assert!(
                close(r.total.total_damage, 550.0),
                "completions_first: got {}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // A segment's effects run BEFORE its proc rolls (the landing
        // order). An on_hit proc (chance `buff.fury`, icd 0, applying
        // `blip`) with seg 0 applying fury (duration 10); weight 1.25,
        // one cast:
        //   seg 0 at 0.5: fury applied, THEN the roll reads it → fires;
        //   seg 1 at 1.25: fury live → fires          → 2 fires.
        // Contrast (effects after the procs): seg 0's roll reads no fury
        //   → 1 fire.
        // --------------------------------------------------------------
        #[test]
        fn a_segments_effects_precede_its_proc_rolls() {
            let seg_fx = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } },
                   "effects": [ { "apply_buff": "fury" } ] },
                 { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let procs = r#""procs": {
                 "ph": { "trigger": "on_hit", "chance": "buff.fury", "icd": 0.0,
                         "apply_buff": "blip" } },"#;
            let r = ev(&simdef(seg_fx, 10.0, procs), 1.25);
            assert_eq!(r.actions["slam"].casts, 1);
            assert_eq!(r.proc_counts["ph"], 2, "{:?}", r.proc_counts);
        }

        // segments [{0 → 100}, {1 → 300}], weight 1: seg 0 lands
        // synchronously at t=0, seg 1 at the horizon t=1 → 400, casts 1.
        #[test]
        fn an_instant_segment_lands_at_its_start_instant() {
            let slam = r#"{ "segments": [
                 { "duration": 0, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 1, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let r = ev(&simdef(slam, 10.0, ""), 1.0);
            assert_eq!(r.actions["slam"].casts, 1);
            assert!(
                close(r.total.total_damage, 400.0),
                "got {}",
                r.total.total_damage
            );
        }

        // Every segment 0 s, no cooldown: an instant cast, so the chain
        // limit fails closed with the instant-cast livelock error.
        #[test]
        fn an_all_instant_segmented_action_hits_the_livelock_guard() {
            let slam = r#"{ "segments": [
                 { "duration": 0, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let e = try_run(
                &simdef(slam, 10.0, ""),
                &seg_build(0.0),
                5.0,
                Mode::Expected,
            )
            .unwrap_err();
            assert!(e.what.contains("instant-cast livelock"), "got: {}", e.what);
            assert!(e.what.contains("`slam`"), "got: {}", e.what);
        }

        // seg 1 duration "-1" → a positioned run error at its start.
        #[test]
        fn a_negative_segment_duration_fails_closed() {
            let slam = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": "-1", "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let e = try_run(
                &simdef(slam, 10.0, ""),
                &seg_build(0.0),
                5.0,
                Mode::Expected,
            )
            .unwrap_err();
            for needle in ["`slam`", "segment 1", "duration"] {
                assert!(e.what.contains(needle), "missing {needle:?} in: {}", e.what);
            }
        }

        // --------------------------------------------------------------
        // Action-level `gain` is credited once per COMPLETED cast, at the
        // LAST landing, before that landing's measure. Observable: each
        // segment's `dmg` reads `rage` at its measure.
        //
        // `rage`: max 100, regen 0 — a resource STARTS FULL at its max
        // (`Sim::new` seeds `amount = max`), so 100 at t=0. `slam` costs
        // 20 rage (paid at cast start) and gains 10 (last landing).
        // seg 0 dmg = 100 + rage, seg 1 dmg = 300 + rage. Weight 2:
        //   t=0     cast 1 pays 20             → rage 80
        //   t=0.5   seg 0: 100 + 80            = 180
        //   t=1.25  seg 1: gain → 90; 300 + 90 = 390
        //   t=1.25  cast 2 pays 20             → rage 70
        //   t=1.75  seg 0: 100 + 70            = 170
        //   t=2.5   seg 1 is past the horizon: never lands, cast 2's
        //           gain is never credited (nothing reads it after).
        //   total = 180 + 390 + 170 = 740, casts 2.
        // Mutation (gain at the FIRST landing): seg 0 reads 90 and 80 →
        //   190 + 390 + 180 = 760. Gain AFTER the last measure: seg 1
        //   reads 80 → 180 + 380 + 170 = 730.
        // Weight 2.5 (cast 2 completes at the horizon): seg 1 of cast 2
        //   gains → 80; 300 + 80 = 380 → 740 + 380 = 1120.
        // --------------------------------------------------------------
        #[test]
        fn action_gain_is_credited_at_the_last_landing_only() {
            let slam = r#"{ "cost": { "rage": 20 }, "gain": { "rage": 10 }, "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": "100 + rage" } } },
                 { "duration": 0.75, "damage": { "stats": { "dmg": "300 + rage" } } } ] }"#;
            let res = r#""resources": { "rage": { "max": "100", "regen_per_sec": "0" } },"#;
            let r = ev(&simdef(slam, 10.0, res), 2.0);
            assert_eq!(r.actions["slam"].casts, 2);
            assert!(
                close(r.total.total_damage, 740.0),
                "got {}",
                r.total.total_damage
            );
            let r = ev(&simdef(slam, 10.0, res), 2.5);
            assert!(
                close(r.total.total_damage, 1120.0),
                "got {}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // The NEXT segment starts AFTER the landing segment's proc rolls
        // (Global Constraints order: effects → procs → next start). An
        // on_hit proc (per_cast, chance 1, icd 0) applies `fury`
        // (duration 10) at seg 0's landing (0.5); seg 1's duration is
        // `0.75 + 0.25 * buff.fury`. Weight 1.25, one cast:
        //   correct order: the proc fires first → fury live when seg 1's
        //     duration is evaluated → 1.0 → lands 1.5, past the horizon,
        //     never lands → total 100 (seg 0 measured before its own
        //     proc), on_hit fires 1.
        //   next-start BEFORE the proc rolls: duration 0.75 → lands 1.25
        //     (the drained horizon) with fury live from seg 0's proc →
        //     300 × 1.5 = 450 → total 550, on_hit fires 2.
        // --------------------------------------------------------------
        #[test]
        fn the_next_segment_starts_after_this_segments_proc_rolls() {
            let slam = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": "0.75 + 0.25 * buff.fury",
                   "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let procs = r#""procs": {
                 "ph": { "trigger": "on_hit", "chance": "1", "icd": 0.0,
                         "rolls": "per_cast", "apply_buff": "fury" } },"#;
            let r = ev(&simdef(slam, 10.0, procs), 1.25);
            assert_eq!(r.proc_counts["ph"], 1, "{:?}", r.proc_counts);
            assert!(
                close(r.total.total_damage, 100.0),
                "got {}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // A per_hit proc over a FRACTIONAL measured hits_per_use fails
        // closed, and on a segment the error names the segment too.
        // seg 1 hits_per_use 2.5 → "action `slam` segment 1 ... 2.5".
        // The same for crit_rolls per_hit (MC, which samples). An
        // unsegmented action keeps naming only "action `slam`".
        // --------------------------------------------------------------
        #[test]
        fn a_fractional_hit_count_error_names_the_segment() {
            let slam = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0.75,
                   "damage": { "stats": { "dmg": 300, "hits_per_use": 2.5 } } } ] }"#;
            let procs = r#""procs": {
                 "ph": { "trigger": "on_hit", "chance": "1", "rolls": "per_hit",
                         "apply_buff": "blip" } },"#;
            let e = try_run(
                &simdef(slam, 10.0, procs),
                &seg_build(0.0),
                5.0,
                Mode::Expected,
            )
            .unwrap_err();
            assert!(
                e.what.contains("action `slam` segment 1"),
                "got: {}",
                e.what
            );
            assert!(e.what.contains("2.5"), "got: {}", e.what);

            let crit = r#"{ "crit_rolls": "per_hit", "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0.75,
                   "damage": { "stats": { "dmg": 300, "hits_per_use": 2.5 } } } ] }"#;
            let mc = Mode::MonteCarlo {
                iterations: 1,
                seed: 1,
            };
            let e = try_run(&simdef(crit, 10.0, ""), &seg_build(0.25), 5.0, mc).unwrap_err();
            assert!(
                e.what.contains("action `slam` segment 1"),
                "got: {}",
                e.what
            );

            let whole = r#"{ "cast_time": "1",
                 "damage": { "stats": { "dmg": 300, "hits_per_use": 2.5 } } }"#;
            let e = try_run(
                &simdef(whole, 10.0, procs),
                &seg_build(0.0),
                5.0,
                Mode::Expected,
            )
            .unwrap_err();
            assert!(e.what.contains("action `slam` measured"), "got: {}", e.what);
            assert!(!e.what.contains("segment"), "got: {}", e.what);
        }

        // --------------------------------------------------------------
        // A one-segment action measured `cast_start` (action-level, and
        // via the segment override) is byte-identical to its unsegmented
        // `cast_start` twin, EV and MC: the segment's own start IS the
        // cast start. cc 0.25, an on_hit proc (chance 0.5) applying
        // `fury` so the world MOVES between start and landing.
        // --------------------------------------------------------------
        #[test]
        fn a_one_segment_cast_start_action_is_identical_to_its_unsegmented_twin() {
            let procs = r#""procs": {
                 "pc": { "trigger": "on_cast", "chance": "1", "apply_buff": "fury" },
                 "ph": { "trigger": "on_hit", "chance": "0.5", "apply_buff": "blip" } },"#;
            let twin = simdef(
                r#"{ "cast_time": "1.25", "measure": "cast_start",
                     "damage": { "stats": { "dmg": 400 } } }"#,
                0.5,
                procs,
            );
            let b = seg_build(0.25);
            for seg in [
                r#"{ "measure": "cast_start", "segments": [
                     { "duration": 1.25, "damage": { "stats": { "dmg": 400 } } } ] }"#,
                r#"{ "segments": [ { "duration": 1.25, "measure": "cast_start",
                     "damage": { "stats": { "dmg": 400 } } } ] }"#,
            ] {
                let one = simdef(seg, 0.5, procs);
                for mode in [
                    Mode::Expected,
                    Mode::MonteCarlo {
                        iterations: 50,
                        seed: 3,
                    },
                ] {
                    let a = try_run(&one, &b, 10.0, mode).unwrap();
                    let t = try_run(&twin, &b, 10.0, mode).unwrap();
                    assert!(a.total.total_damage > 0.0);
                    assert_eq!(
                        serde_json::to_string(&a).unwrap(),
                        serde_json::to_string(&t).unwrap(),
                        "{mode:?}"
                    );
                }
            }
        }

        // --------------------------------------------------------------
        // fury (duration 0.5) applied by seg 0's effects at 0.5 expires
        // at 1.0; seg 1 lands 1.25. Weight 1.25 (one cast, drained):
        //   (i)   defaults                                   100 + 300 = 400
        //   (ii)  seg 1 measure cast_start (at 0.5, fury)    100 + 450 = 550
        //   (iii) action cast_start, no seg override: seg 0 at the cast
        //         start (100), seg 1 at 0.5 (fury) → 450     = 550
        //   (iv)  action cast_start, seg 1 override
        //         cast_complete (fury gone at 1.25)          = 400
        // --------------------------------------------------------------
        #[test]
        fn per_segment_measure_resolution_cells() {
            let segs = |action_measure: &str, seg1_measure: &str| {
                format!(
                    r#"{{ {action_measure}
                       "segments": [
                         {{ "duration": 0.5, "damage": {{ "stats": {{ "dmg": 100 }} }},
                            "effects": [ {{ "apply_buff": "fury" }} ] }},
                         {{ "duration": 0.75, {seg1_measure}
                            "damage": {{ "stats": {{ "dmg": 300 }} }} }} ] }}"#
                )
            };
            let cs = r#""measure": "cast_start","#;
            let cc = r#""measure": "cast_complete","#;
            for (name, slam, want) in [
                ("(i) defaults", segs("", ""), 400.0),
                ("(ii) seg 1 cast_start", segs("", cs), 550.0),
                ("(iii) action cast_start", segs(cs, ""), 550.0),
                (
                    "(iv) action cast_start, seg 1 cast_complete",
                    segs(cs, cc),
                    400.0,
                ),
            ] {
                let r = ev(&simdef(&slam, 0.5, ""), 1.25);
                assert!(
                    close(r.total.total_damage, want),
                    "{name}: got {} want {want}",
                    r.total.total_damage
                );
            }
        }

        // --------------------------------------------------------------
        // `segments_done` is incremented at each landing BEFORE its
        // measure: seg 0 dmg `100 * segments_done` reads 1 → 100; seg 1
        // reads 2 → 200; total 300 (weight 1.25). Contrast (incremented
        // after the measure): 0 + 100 = 100.
        // --------------------------------------------------------------
        #[test]
        fn segments_done_counts_the_landing_being_measured() {
            let slam = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": "100 * segments_done" } } },
                 { "duration": 0.75, "damage": { "stats": { "dmg": "100 * segments_done" } } } ] }"#;
            let r = ev(&simdef(slam, 10.0, ""), 1.25);
            assert!(
                close(r.total.total_damage, 300.0),
                "got {}",
                r.total.total_damage
            );
        }

        // `100 * segments_remain` at each landing: seg 0 → 1 still to
        // land → 100; seg 1 → 0 → 0. Total 100 (weight 1.25).
        #[test]
        fn segments_remain_counts_segments_still_to_land() {
            let slam = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": "100 * segments_remain" } } },
                 { "duration": 0.75, "damage": { "stats": { "dmg": "100 * segments_remain" } } } ] }"#;
            let r = ev(&simdef(slam, 10.0, ""), 1.25);
            assert!(
                close(r.total.total_damage, 100.0),
                "got {}",
                r.total.total_damage
            );
        }

        // Both symbols are 0 whenever the rotation decides (idle), so a
        // `when` reading them cannot wedge it: weight 5 → 4 casts. Also
        // 0 for an unsegmented action even mid-landing: its damage
        // `100 + segments_done + segments_remain` stays 100 (4 × 100).
        #[test]
        fn the_segment_symbols_read_zero_at_a_rotation_decision() {
            let rot = r#"{ "rules": [ { "action": "slam",
                  "when": "and(segments_done == 0, segments_remain == 0)" } ] }"#;
            let plan = seg_plan();
            let sd: SimDef = serde_json::from_str(&simdef(&slam_with(""), 10.0, "")).unwrap();
            let rotation: Rotation = serde_json::from_str(rot).unwrap();
            let sp = sim_compile(&plan, &sd, &rotation).unwrap();
            let r = run(&plan, &sp, &seg_build(0.0), &fight(5.0), Mode::Expected).unwrap();
            assert_eq!(r.actions["slam"].casts, 4);

            let whole = r#"{ "cast_time": "1.25", "damage": { "stats": {
                 "dmg": "100 + segments_done + segments_remain" } } }"#;
            let r = ev(&simdef(whole, 10.0, ""), 5.0);
            assert!(
                close(r.total.total_damage, 400.0),
                "got {}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // crit_rolls applies to EACH segment's own hits. cc 0.25, both
        // segments hits_per_use 5, crit_rolls per_hit, a per_cast
        // on_crit proc (chance 1, icd 0); weight 5 (4 casts, 8 damaging
        // landings): each landing weighs 1 − 0.75^5 = 781/1024, so
        // 8 × 781/1024 = 6.1015625 → 6 fires. Contrast crit_rolls
        // per_cast: 8 × 0.25 = 2.
        // --------------------------------------------------------------
        #[test]
        fn crit_rolls_applies_to_each_segments_own_hits() {
            let segs = |crit: &str| {
                format!(
                    r#"{{ {crit} "segments": [
                       {{ "duration": 0.5,
                          "damage": {{ "stats": {{ "dmg": 100, "hits_per_use": 5 }} }} }},
                       {{ "duration": 0.75,
                          "damage": {{ "stats": {{ "dmg": 300, "hits_per_use": 5 }} }} }} ] }}"#
                )
            };
            let procs = r#""procs": {
                 "pk": { "trigger": "on_crit", "chance": "1", "icd": 0.0,
                         "rolls": "per_cast", "apply_buff": "blip" } },"#;
            let b = seg_build(0.25);
            let r = try_run(
                &simdef(&segs(r#""crit_rolls": "per_hit","#), 10.0, procs),
                &b,
                5.0,
                Mode::Expected,
            )
            .unwrap();
            assert_eq!(r.proc_counts["pk"], 6, "{:?}", r.proc_counts);
            let r = try_run(&simdef(&segs(""), 10.0, procs), &b, 5.0, Mode::Expected).unwrap();
            assert_eq!(r.proc_counts["pk"], 2, "{:?}", r.proc_counts);
        }

        // --------------------------------------------------------------
        // The segment symbols hold their LAST-landing values through that
        // landing's whole transaction (action effects, proc rolls) and
        // reset only afterwards. An on_hit proc (per_cast, icd 0) with
        // chance `segments_done == 2` fires only at a cast's last
        // landing (done = 2): weight 5 = 4 casts → 4 fires (seg 0 reads
        // 1 → chance 0). Reset-before-procs reads 0 → 0 fires.
        // --------------------------------------------------------------
        #[test]
        fn last_landing_procs_read_the_final_segment_count() {
            let procs = r#""procs": {
                 "ph": { "trigger": "on_hit", "chance": "segments_done == 2", "icd": 0.0,
                         "rolls": "per_cast", "apply_buff": "blip" },
                 "pr": { "trigger": "on_hit", "chance": "segments_remain == 0", "icd": 0.0,
                         "rolls": "per_cast", "apply_buff": "blip" } },"#;
            let r = ev(&simdef(&slam_with(""), 10.0, procs), 5.0);
            assert_eq!(r.proc_counts["ph"], 4, "{:?}", r.proc_counts);
            // remain == 0 holds at the last landing only: also 4.
            assert_eq!(r.proc_counts["pr"], 4, "{:?}", r.proc_counts);
        }

        // --------------------------------------------------------------
        // The ACTION-level effects of the last landing also read the
        // final count. `mark`'s duration is `segments_done` (2 at the
        // last landing; 0 if the reset ran first). Weight 2: cast 1's
        // segments land 0.5 / 1.25, its action effect applies `mark` at
        // 1.25 for 2 s (to 3.25, past the horizon); cast 2's segment 1
        // would land 2.5 > 2, never. Live over [1.25, 2.0] = 0.75 s of
        // 2 → uptime 0.375, applications 1.
        // --------------------------------------------------------------
        #[test]
        fn last_landing_action_effects_read_the_final_segment_count() {
            let slam = slam_with(r#""effects": [ { "apply_buff": "mark" } ],"#);
            let json = simdef(&slam, 10.0, "").replace(
                r#""blip": { "duration": 0.1 }"#,
                r#""blip": { "duration": 0.1 }, "mark": { "duration": "segments_done" }"#,
            );
            let r = ev(&json, 2.0);
            let m = &r.buffs["mark"];
            assert_eq!(m.applications, 1, "{m:?}");
            assert!(close(m.uptime, 0.375), "got {}", m.uptime);
        }

        // --------------------------------------------------------------
        // The action-level `effects` of a SEGMENTED action run at the
        // last landing and capture the LAST segment's world: its
        // `damage.stats` overlay (or the plain build for a wind-up last
        // segment), at that segment's measure instant. `dot` is a
        // 0.2 s SNAPSHOT `tick_objective` buff on `hit = dmg × (1 +
        // bonus/100) × event_factors`; cc 0 → event_factors 1; plain
        // build dmg 50, bonus 0. Segment 0 lands 0.5 and applies `fury`
        // (+50 bonus, 0.5 s → gone at 1.0); the last segment lands 1.25
        // and the action effect applies `dot`, ticking 1.25..1.45 (weight
        // 1.5; cast 2's first landing, 1.75, never happens):
        //   (A) last segment damaging, dmg 300, cast_complete:
        //       rate 300 × 1 × 1 = 300 → 0.2 × 300 = 60
        //   (B) last segment a wind-up: plain build, rate 50 →
        //       0.2 × 50 = 10
        //   (C) last segment dmg 300 measured cast_start at 0.5, when
        //       `fury` is live: rate 300 × 1.5 = 450 → 0.2 × 450 = 90
        // Mutation (the action-level effects read a plain `Part::Whole`
        // capture instead of the landing's world): A → 10 (not 60) and
        // C → 10 (not 90).
        // --------------------------------------------------------------
        #[test]
        fn action_effects_on_a_segmented_action_capture_the_last_segments_world() {
            let seg0 = r#"{ "duration": 0.5, "damage": { "stats": { "dmg": 100 } },
                            "effects": [ { "apply_buff": "fury" } ] }"#;
            let dot_of = |last: &str| {
                let slam = format!(
                    r#"{{ "effects": [ {{ "apply_buff": "dot" }} ],
                          "segments": [ {seg0}, {last} ] }}"#
                );
                let json = simdef(&slam, 0.5, "").replace(
                    r#""blip": { "duration": 0.1 }"#,
                    r#""blip": { "duration": 0.1 },
                       "dot": { "duration": 0.2,
                                "tick_objective": { "objective": "hit", "snapshot": true } }"#,
                );
                let build: BuildState =
                    serde_json::from_str(r#"{ "stats": { "dmg": 50.0, "cc": 0.0 } }"#).unwrap();
                let r = try_run(&json, &build, 1.5, Mode::Expected).unwrap();
                assert_eq!(r.buffs["dot"].applications, 1, "{:?}", r.buffs["dot"]);
                r.buffs["dot"].damage
            };
            let a = dot_of(r#"{ "duration": 0.75, "damage": { "stats": { "dmg": 300 } } }"#);
            let b = dot_of(r#"{ "duration": 0.75 }"#);
            let c = dot_of(
                r#"{ "duration": 0.75, "measure": "cast_start",
                     "damage": { "stats": { "dmg": 300 } } }"#,
            );
            assert!(close(a, 60.0), "(A) damaging last segment: got {a}");
            assert!(close(b, 10.0), "(B) wind-up last segment: got {b}");
            assert!(close(c, 90.0), "(C) cast_start last segment: got {c}");
        }

        // --------------------------------------------------------------
        // A proc-fired FREE cast at a landing of a segmented cast reads
        // the in-flight rotation cast's segment words (like a proc
        // `chance` at that instant). `echo` (unsegmented, free-cast by an
        // on_hit proc, chance 1, icd 0) deals `100 × segments_done`.
        // Weight 1.25: the proc fires at landing 0.5 (done 1 → 100) and
        // at 1.25 (done 2 → 200) → echo 300, total 400 + 300 = 700.
        // Mutation (reset the words before the last landing's effects and
        // procs): the second free cast reads 0 → echo 100 (not 300).
        // --------------------------------------------------------------
        #[test]
        fn a_free_cast_at_a_landing_reads_the_in_flight_casts_segment_words() {
            let json = format!(
                r#"{{ "procs": {{ "pe": {{ "trigger": "on_hit", "chance": "1", "icd": 0.0,
                                         "rolls": "per_cast", "cast_action": "echo" }} }},
                     "actions": {{
                       "slam": {{ "segments": {SLAM} }},
                       "echo": {{ "cast_time": "1",
                                  "damage": {{ "stats": {{ "dmg": "100 * segments_done" }} }} }} }},
                     "buffs": {{}}, "damage_objective": "hit" }}"#
            );
            let r = ev(&json, 1.25);
            assert!(
                close(r.actions["echo"].damage, 300.0),
                "echo got {}",
                r.actions["echo"].damage
            );
            assert!(
                close(r.total.total_damage, 700.0),
                "got {}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // MC x segments. cc 0.5, two damaging segments of hits_per_use 50,
        // weight 5 → 4 casts, 8 landings, 400 hits; ONE iteration so the
        // proc counts are exact (no pooled-mean rounding).
        //  - crit_rolls per_hit + per_hit `on_crit` / `on_non_crit`
        //    procs (chance 1, icd 0): every one of the 400 hits is
        //    sampled and gates exactly one of the pair → pc + pn == 400,
        //    whatever the seed. Were each landing's hits to share ONE
        //    mask, pc would be a multiple of 50; independent per-hit
        //    draws leave pc % 50 != 0 (true at the fixed seed).
        //  - contrast, per_cast sampling: one shared mask per landing →
        //    pc + pn == 8.
        //  - ICD across the two landings of a cast (different instants):
        //    landings 0.5, 1.25, 1.75, 2.5, 3.0, 3.75, 4.25, 5.0 (gaps
        //    0.75/0.5 alternating); an on_hit per_cast proc, chance 1:
        //    icd 0.6 fires at 0.5, 1.25, 2.5, 3.75, 5.0 = 5; icd 0.8
        //    fires at 0.5, 1.75, 3.0, 4.25 = 4; icd 0.4 fires at all 8.
        // Mutation (per-hit sampling skipped for segmented parts):
        // pc % 50 == 0 (shared masks). Mutation (ICD gate ignored): 8, not 5.
        // --------------------------------------------------------------
        #[test]
        fn mc_segmented_casts_sample_crit_per_segment() {
            let segs = |crit: &str| {
                format!(
                    r#"{{ {crit} "segments": [
                       {{ "duration": 0.5,
                          "damage": {{ "stats": {{ "dmg": 100, "hits_per_use": 50 }} }} }},
                       {{ "duration": 0.75,
                          "damage": {{ "stats": {{ "dmg": 300, "hits_per_use": 50 }} }} }} ] }}"#
                )
            };
            let procs = |rolls: &str| {
                format!(
                    r#""procs": {{
                     "pc": {{ "trigger": "on_crit", "chance": "1", "icd": 0.0,
                              "rolls": "{rolls}", "apply_buff": "blip" }},
                     "pn": {{ "trigger": "on_non_crit", "chance": "1", "icd": 0.0,
                              "rolls": "{rolls}", "apply_buff": "blip" }} }},"#
                )
            };
            let mc = Mode::MonteCarlo {
                iterations: 1,
                seed: 20261126,
            };
            let b = seg_build(0.5);
            let r = try_run(
                &simdef(
                    &segs(r#""crit_rolls": "per_hit","#),
                    10.0,
                    &procs("per_hit"),
                ),
                &b,
                5.0,
                mc,
            )
            .unwrap();
            let (pc, pn) = (r.proc_counts["pc"], r.proc_counts["pn"]);
            assert_eq!(pc + pn, 400, "per_hit: {:?}", r.proc_counts);
            // A shared mask per landing could only give a multiple of 50.
            assert!(pc % 50 != 0, "per_hit: {:?}", r.proc_counts);
            let r = try_run(
                &simdef(
                    &segs(r#""crit_rolls": "per_cast","#),
                    10.0,
                    &procs("per_cast"),
                ),
                &b,
                5.0,
                mc,
            )
            .unwrap();
            assert_eq!(
                r.proc_counts["pc"] + r.proc_counts["pn"],
                8,
                "per_cast: {:?}",
                r.proc_counts
            );

            for (icd, want) in [(0.6, 5), (0.8, 4), (0.4, 8)] {
                let p = format!(
                    r#""procs": {{ "ph": {{ "trigger": "on_hit", "chance": "1", "icd": {icd},
                                          "rolls": "per_cast", "apply_buff": "blip" }} }},"#
                );
                let r = try_run(&simdef(&slam_with(""), 10.0, &p), &b, 5.0, mc).unwrap();
                assert_eq!(r.proc_counts["ph"], want, "icd {icd}: {:?}", r.proc_counts);
            }
        }

        // ==============================================================
        // Slice 5 — player cancels (`interrupt`, `interrupt_if`).
        //
        // Shared fixture: `slam` = SLAM (`[0.5 → 100, 0.75 → 300]`),
        // `jab` = `cast_time 0.25, cooldown 2, dmg 50`, rules
        // `[jab, slam(+interrupt fields)]`, weight 5, EV.
        // ==============================================================

        /// The fixture's `jab`, verbatim.
        const JAB: &str =
            r#"{ "cast_time": "0.25", "cooldown": 2.0, "damage": { "stats": { "dmg": 50 } } }"#;

        /// A simdef with actions `slam` and `jab`, two 0.1 s
        /// contribution-free buffs `fury` and `blip` to count
        /// applications of, and `rest` spliced in as further top-level
        /// fields (each with a trailing comma).
        fn cancel_simdef(slam_json: &str, jab_json: &str, rest: &str) -> String {
            format!(
                r#"{{ {rest}
                     "actions": {{ "slam": {slam_json}, "jab": {jab_json} }},
                     "buffs": {{ "fury": {{ "duration": 0.1 }}, "blip": {{ "duration": 0.1 }} }},
                     "damage_objective": "hit" }}"#
            )
        }

        /// Run `simdef_json` under the rotation `rules_json` (a JSON
        /// array of rules) — `ROT`'s sibling for the two-action fixtures.
        fn cancel_run(
            simdef_json: &str,
            rules_json: &str,
            weight: f64,
            mode: Mode,
        ) -> Result<SimReport, PlanError> {
            let plan = seg_plan();
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation =
                serde_json::from_str(&format!(r#"{{ "rules": {rules_json} }}"#)).unwrap();
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            run(&plan, &sim_plan, &seg_build(0.0), &fight(weight), mode)
        }

        fn cancel_ev(simdef_json: &str, rules_json: &str, weight: f64) -> SimReport {
            cancel_run(simdef_json, rules_json, weight, Mode::Expected).unwrap()
        }

        /// `[jab, slam + slam_rule_extra]` — `slam_rule_extra` is spliced
        /// into slam's rule object (each field with a trailing comma).
        fn jab_over_slam(slam_rule_extra: &str) -> String {
            format!(r#"[ {{ "action": "jab" }}, {{ {slam_rule_extra} "action": "slam" }} ]"#)
        }

        fn assert_total(r: &SimReport, want: f64, what: &str) {
            assert!(
                close(r.total.total_damage, want),
                "{what}: got {} (want {want})",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // With `interrupt: true`:
        //   jab 0–0.25 (ready 2);
        //   slam 0.25: lands 0.75 (jab not ready), 1.5;
        //   slam 1.5: lands 2.0, jab ready → CANCELLED; jab 2.0–2.25
        //     (ready 4);
        //   slam 2.25: lands 2.75, 3.5;
        //   slam 3.5: lands 4.0 → CANCELLED; jab 4.0–4.25;
        //   slam 4.25: lands 4.75; segment 1 (5.5) is past the horizon.
        //   jab 3 × 50 = 150; slam seg 0 × 5 = 500, seg 1 × 2 = 600
        //   → 1250, slam casts 5, cancelled 2, jab casts 3.
        // Without (the contrast): jab 0–0.25; slam 0.75/1.5, 2.0/2.75;
        //   jab 2.75–3.0 (ready 4.75); slam 3.5/4.25, 4.75
        //   → jab 100 + slam 4 × 100 + 3 × 300 = 1400, cancelled 0.
        // --------------------------------------------------------------
        #[test]
        fn a_higher_rule_cancels_at_a_boundary() {
            let def = cancel_simdef(&slam_with(""), JAB, "");
            let r = cancel_ev(&def, &jab_over_slam(r#""interrupt": true,"#), 5.0);
            assert_total(&r, 1250.0, "interrupt");
            assert_eq!(r.actions["slam"].casts, 5);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 3);
            assert_eq!(r.actions["jab"].cancelled, 0);

            let r = cancel_ev(&def, &jab_over_slam(""), 5.0);
            assert_total(&r, 1400.0, "no interrupt");
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 2);
        }

        // `interrupt_if` gates the check: at the fixture's only non-last
        // boundary `segments_done` = 1, so `>= 1` is the 1250 timeline
        // and `>= 2` never cancels → 1400.
        #[test]
        fn interrupt_if_gates_the_cancel() {
            let def = cancel_simdef(&slam_with(""), JAB, "");
            let r = cancel_ev(
                &def,
                &jab_over_slam(r#""interrupt_if": "segments_done >= 1","#),
                5.0,
            );
            assert_total(&r, 1250.0, ">= 1");
            assert_eq!(r.actions["slam"].cancelled, 2);
            let r = cancel_ev(
                &def,
                &jab_over_slam(r#""interrupt_if": "segments_done >= 2","#),
                5.0,
            );
            assert_total(&r, 1400.0, ">= 2");
            assert_eq!(r.actions["slam"].cancelled, 0);
        }

        // Rules `[slam(interrupt), jab]`: no rule ranks above slam, and
        // slam itself (same rule) never cancels. Back-to-back slams at
        // 0, 1.25, 2.5, 3.75 → 4 × 400 = 1600 (the
        // `a_segmented_cast_credits_each_landed_segment` timeline),
        // cancelled 0, jab never cast.
        #[test]
        fn a_lower_or_same_rule_never_cancels() {
            let def = cancel_simdef(&slam_with(""), JAB, "");
            let r = cancel_ev(
                &def,
                r#"[ { "action": "slam", "interrupt": true }, { "action": "jab" } ]"#,
                5.0,
            );
            assert_total(&r, 1600.0, "slam on top");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 0);
        }

        // jab `when: "0"` is never eligible, so it never cancels: slam
        // runs back-to-back → 1600, cancelled 0 (contrast: the eligible
        // jab of `a_higher_rule_cancels_at_a_boundary` → 1250, 2).
        #[test]
        fn a_higher_rule_that_is_not_eligible_does_not_cancel() {
            let def = cancel_simdef(&slam_with(""), JAB, "");
            let r = cancel_ev(
                &def,
                r#"[ { "action": "jab", "when": "0" },
                     { "action": "slam", "interrupt": true } ]"#,
                5.0,
            );
            assert_total(&r, 1600.0, "jab ineligible");
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 0);
        }

        // --------------------------------------------------------------
        // A higher rule that passes `when` and its cooldown but cannot
        // AFFORD its cost does not cancel. jab costs 60 of a 100-rage
        // pool (starts full, regen 0): jab 0–0.25 pays → 40 left (ready
        // 2). slam 0.25: 0.75, 1.5; slam 1.5: 2.0 — jab is ready but
        // 40 < 60, no cancel; slam 2.75; slam 2.75: 3.25, 4.0; slam
        // 4.0: 4.5, 5.25 (past the horizon). jab 50 + seg 0 × 4 (400) +
        // seg 1 × 3 (900) = 1350, slam casts 4, cancelled 0, jab casts 1.
        // Contrast: a free jab is the 1250 timeline with cancelled 2.
        // --------------------------------------------------------------
        #[test]
        fn a_higher_rule_that_cannot_afford_its_cost_does_not_cancel() {
            let res = r#""resources": { "rage": { "max": "100", "regen_per_sec": "0" } },"#;
            let jab = r#"{ "cast_time": "0.25", "cooldown": 2.0, "cost": { "rage": 60 },
                           "damage": { "stats": { "dmg": 50 } } }"#;
            let r = cancel_ev(
                &cancel_simdef(&slam_with(""), jab, res),
                &jab_over_slam(r#""interrupt": true,"#),
                5.0,
            );
            assert_total(&r, 1350.0, "unaffordable jab");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 1);
        }

        // --------------------------------------------------------------
        // `interrupt_if` reads an objective: its Plain-world fill happens
        // at the boundary. Build dmg 10 makes the plain-world `hit` = 10
        // (the actions' own `damage.stats` override dmg, so the fixture
        // timelines keep their numbers). `objective.hit == 10` is the
        // 1250 timeline, cancelled 2. `objective.hit == 0` (what an
        // unfilled slot would read) never cancels: the 1400 timeline,
        // cancelled 0. (Both timelines hand-derived at
        // `a_higher_rule_cancels_at_a_boundary`.)
        // --------------------------------------------------------------
        #[test]
        fn interrupt_if_reading_an_objective_decides_the_cancel() {
            let plan = seg_plan();
            let simdef: SimDef =
                serde_json::from_str(&cancel_simdef(&slam_with(""), JAB, "")).unwrap();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 10.0, "cc": 0.0 } }"#).unwrap();
            let go = |gate: &str| {
                let rot: Rotation = serde_json::from_str(&format!(
                    r#"{{ "rules": {} }}"#,
                    jab_over_slam(&format!(r#""interrupt": true, "interrupt_if": "{gate}","#))
                ))
                .unwrap();
                let sp = sim_compile(&plan, &simdef, &rot).unwrap();
                run(&plan, &sp, &build, &fight(5.0), Mode::Expected).unwrap()
            };
            let r = go("objective.hit == 10");
            assert_total(&r, 1250.0, "objective.hit == 10");
            assert_eq!(r.actions["slam"].cancelled, 2);
            let r = go("objective.hit == 0");
            assert_total(&r, 1400.0, "objective.hit == 0");
            assert_eq!(r.actions["slam"].cancelled, 0);
        }

        // --------------------------------------------------------------
        // A higher rule naming the SAME action cancels and restarts it:
        // rules `[slam when segments_done >= 1, slam interrupt]`. At a
        // decision `segments_done` is 0, so rule 1 casts; at a boundary
        // it is 1, so rule 0 is eligible (no cooldown, no cost) and
        // cancels.
        //   A 0 (rule 1): 0.5 (100) → CANCELLED; B 0.5 (rule 0, no
        //   interrupt): 1.0, 1.75 (100 + 300); C 1.75 (rule 1): 2.25
        //   (100) → CANCELLED; D 2.25: 2.75, 3.5 (100 + 300); E 3.5:
        //   4.0 (100) → CANCELLED; F 4.0: 4.5 (100), 5.25 never.
        //   100 + 400 + 100 + 400 + 100 + 100 = 1200, casts 6,
        //   cancelled 3. Contrast: no `interrupt` → 4 uncancelled casts,
        //   1600.
        // --------------------------------------------------------------
        #[test]
        fn a_higher_rule_naming_the_same_action_cancels_and_restarts() {
            let def = cancel_simdef(&slam_with(""), JAB, "");
            let rules = |interrupt: &str| {
                format!(
                    r#"[ {{ "action": "slam", "when": "segments_done >= 1" }},
                         {{ "action": "slam" {interrupt} }} ]"#
                )
            };
            let r = cancel_ev(&def, &rules(r#", "interrupt": true"#), 5.0);
            assert_total(&r, 1200.0, "same-action cancel");
            assert_eq!(r.actions["slam"].casts, 6);
            assert_eq!(r.actions["slam"].cancelled, 3);
            let r = cancel_ev(&def, &rules(""), 5.0);
            assert_total(&r, 1600.0, "no interrupt");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 0);
        }

        // --------------------------------------------------------------
        // A 3-segment slam `[0.5 → 100, 0.5 → 200, 0.5 → 300]`, the
        // fixture's jab, weight 5.
        // `interrupt_if: "segments_done == 2"` (second boundary only):
        //   jab 0–0.25 (ready 2);
        //   A 0.25: 0.75, 1.25 (jab not ready), 1.75        → 600;
        //   B 1.75: 2.25 (sd 1: no check), 2.75 → CANCELLED → 300;
        //   jab 2.75–3.0 (ready 4.75);
        //   C 3.0: 3.5, 4.0 (jab not ready), 4.5            → 600;
        //   D 4.5: 5.0 (the horizon), rest cut               → 100.
        //   jab 2 × 50 + 1600 = 1700; slam casts 4, cancelled 1.
        // `== 1` (first boundary only):
        //   jab 0–0.25; A 0.25: 0.75 (not ready), 1.25, 1.75 → 600;
        //   B 1.75: 2.25 → CANCELLED → 100; jab 2.25–2.5 (ready 4.25);
        //   C 2.5: 3.0, 3.5, 4.0 → 600;
        //   D 4.0: 4.5 (ready 4.25) → CANCELLED → 100; jab 4.5–4.75;
        //   E 4.75: segment 0 (5.25) never lands — not counted.
        //   jab 3 × 50 + 1400 = 1550; slam casts 4, cancelled 2.
        // --------------------------------------------------------------
        #[test]
        fn a_cancel_at_segment_0_vs_later() {
            let slam3 = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0.5, "damage": { "stats": { "dmg": 200 } } },
                 { "duration": 0.5, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let def = cancel_simdef(slam3, JAB, "");
            let r = cancel_ev(
                &def,
                &jab_over_slam(r#""interrupt_if": "segments_done == 2","#),
                5.0,
            );
            assert_total(&r, 1700.0, "== 2");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 1);
            assert_eq!(r.actions["jab"].casts, 2);

            let r = cancel_ev(
                &def,
                &jab_over_slam(r#""interrupt_if": "segments_done == 1","#),
                5.0,
            );
            assert_total(&r, 1550.0, "== 1");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 3);
        }

        // --------------------------------------------------------------
        // The fixture timeline (slams A..E begin 0.25, 1.5, 2.25, 3.5,
        // 4.25; B and D cancelled; E cut by the horizon), with slam
        // costing 10 `rage` and gaining 10 (last landing only), an
        // action-level `effects` apply of `blip` (last landing only),
        // and segment 0 applying `fury`. `rage`: max 100, regen 0,
        // starts full. jab dmg = `50 + rage`, measured at its
        // completion:
        //   jab 0.25 (before A pays)              → 50 + 100 = 150;
        //   A pays → 90, completes → 100; B pays → 90, CANCELLED (no
        //     gain); jab 2.25                     → 50 + 90  = 140;
        //   C pays → 80, completes → 90; D pays → 80, CANCELLED;
        //     jab 4.25                            → 50 + 80  = 130.
        //   jab damage 420. Mutation (gain on cancel): 150 × 3 = 450.
        // blip: completed slams only (A, C) → 2 (4 if a cancel ran the
        //   action-level effects). fury: once per landed segment 0
        //   (A..E) → 5.
        // --------------------------------------------------------------
        #[test]
        fn a_cancelled_cast_keeps_landed_segments_only() {
            let slam = r#"{ "cost": { "rage": 10 }, "gain": { "rage": 10 },
                 "effects": [ { "apply_buff": "blip" } ],
                 "segments": [
                   { "duration": 0.5, "damage": { "stats": { "dmg": 100 } },
                     "effects": [ { "apply_buff": "fury" } ] },
                   { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let jab = r#"{ "cast_time": "0.25", "cooldown": 2.0,
                           "damage": { "stats": { "dmg": "50 + rage" } } }"#;
            let res = r#""resources": { "rage": { "max": "100", "regen_per_sec": "0" } },"#;
            let r = cancel_ev(
                &cancel_simdef(slam, jab, res),
                &jab_over_slam(r#""interrupt": true,"#),
                5.0,
            );
            assert_eq!(r.actions["slam"].casts, 5);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 3);
            assert!(
                close(r.actions["jab"].damage, 420.0),
                "jab damage (reads rage): got {}",
                r.actions["jab"].damage
            );
            assert!(
                close(r.actions["slam"].damage, 1100.0),
                "slam damage: got {}",
                r.actions["slam"].damage
            );
            assert_eq!(r.buffs["blip"].applications, 2, "action-level effects");
            assert_eq!(r.buffs["fury"].applications, 5, "segment 0 effects");
        }

        // --------------------------------------------------------------
        // A cancel into an INSTANT winner: jab `cast_time 0, cooldown
        // 1.75, dmg 50`, slam = SLAM, weight 5:
        //   t=0 jab (ready 1.75), then slam A 0: 0.5, 1.25;
        //   B 1.25: 1.75 → CANCELLED; jab completes AT 1.75 (ready 3.5)
        //     and the rotation re-decides at once: C 1.75: 2.25, 3.0;
        //   D 3.0: 3.5 → CANCELLED; jab 3.5 (ready 5.25);
        //   E 3.5: 4.0, 4.75; F 4.75: segment 0 (5.25) never lands.
        //   jab 3 × 50 + seg 0 × 5 (A..E) 500 + seg 1 × 3 (A, C, E) 900
        //   → 1550, slam casts 5, cancelled 2.
        // --------------------------------------------------------------
        #[test]
        fn a_cancel_into_an_instant_action_redecides_at_once() {
            let jab0 =
                r#"{ "cast_time": "0", "cooldown": 1.75, "damage": { "stats": { "dmg": 50 } } }"#;
            let r = cancel_ev(
                &cancel_simdef(&slam_with(""), jab0, ""),
                &jab_over_slam(r#""interrupt": true,"#),
                5.0,
            );
            assert_total(&r, 1550.0, "instant winner");
            assert_eq!(r.actions["slam"].casts, 5);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 3);
        }

        // ==============================================================
        // `defaults.interrupt_before_landing`: the check runs BEFORE a
        // non-last segment lands, against the state it lands into; a cut
        // lets that segment land and then ends the cast, and the next
        // decision is a fresh one.
        // ==============================================================

        const BEFORE: &str = r#""defaults": { "interrupt_before_landing": true },"#;

        // The fixture with `interrupt_if: "segments_done == 0"`: the gate
        // reads the PRE-landing state, where segments_done is 0 at the
        // only non-last boundary.
        // Before:
        //   jab 0–0.25 (ready 2); A 0.25: check at 0.75 (jab not
        //   ready), seg 0 lands, 1.5 → 400;
        //   B 1.5: check at 2.0 → cut; seg 0 lands (100), the cast
        //   ends; the fresh decision casts jab 2.0–2.25 (ready 4);
        //   C 2.25: 2.75, 3.5 → 400; D 3.5: 4.0 cut (100); jab
        //   4.0–4.25; E 4.25: 4.75 (100), 5.5 past the horizon.
        //   jab 150 + slam 1100 → 1250, cancelled 2.
        // After (the default): segments_done is 1 at that boundary, the
        //   gate never holds → the 1400 no-interrupt timeline.
        #[test]
        fn interrupt_before_landing_reads_the_pre_landing_state() {
            let rules = jab_over_slam(r#""interrupt_if": "segments_done == 0","#);
            let r = cancel_ev(&cancel_simdef(&slam_with(""), JAB, BEFORE), &rules, 5.0);
            assert_total(&r, 1250.0, "before landing");
            assert_eq!(r.actions["slam"].casts, 5);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 3);

            let r = cancel_ev(&cancel_simdef(&slam_with(""), JAB, ""), &rules, 5.0);
            assert_total(&r, 1400.0, "after landing");
            assert_eq!(r.actions["slam"].cancelled, 0);
        }

        // slam's segment 0 applies `fury` (0.6 s); jab is ruled
        // `when: "buff.fury == 0"`. A cut decided before segment 0 lands
        // finds jab eligible, but the landing raises fury, so the fresh
        // decision after it skips jab and restarts slam.
        //   jab 0–0.25 (ready 2);
        //   A 0.25: 0.75 (jab not ready; fury to 1.35), 1.5 → 400;
        //   B 1.5: check at 2.0 (fury down, jab ready) → cut; seg 0
        //     lands (100, fury to 2.6); fresh decision: fury up, so
        //     slam C 2.0: 2.5 (fury up: no cut; fury to 3.1), 3.25;
        //   3.25: jab (ready) 3.25–3.5 (ready 5.25);
        //   D 3.5: 4.0 (jab not ready), 4.75; E 4.75: 5.25 past.
        //   jab 100 + slam 4 × 100 + 3 × 300 → 1400; slam casts 4,
        //   cancelled 1, jab casts 2.
        // Mutation (begin the pre-landing winner): jab at 2.0 → jab
        //   casts 3.
        #[test]
        fn a_cut_before_landing_redecides_after_the_landing() {
            let slam = slam_with("").replacen(
                r#"{ "duration": 0.5,"#,
                r#"{ "duration": 0.5, "effects": [ { "apply_buff": "fury" } ],"#,
                1,
            );
            assert!(slam.contains("fury"), "the segment fixture changed: {slam}");
            let def = cancel_simdef(&slam, JAB, BEFORE).replace(
                r#""fury": { "duration": 0.1 }"#,
                r#""fury": { "duration": 0.6 }"#,
            );
            let r = cancel_ev(
                &def,
                r#"[ { "action": "jab", "when": "buff.fury == 0" },
                     { "action": "slam", "interrupt": true } ]"#,
                5.0,
            );
            assert_total(&r, 1400.0, "redecide");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 1);
            assert_eq!(r.actions["jab"].casts, 2);
        }

        // `interrupt_immediate`: under `interrupt_before_landing` the cut
        // ignores the GCD lock; the next cast waits for it. slam holds a
        // 1 s GCD, jab a 0.25 s one; rules `[jab, slam(interrupt)]`.
        // Without immediate:
        //   jab 0–0.25 (ready 2); A 0.25 (lock 1.25): 0.75, 1.5;
        //   B 1.5 (lock 2.5): 2.0 jab off cooldown but locked → no
        //   cut; 2.75; jab 2.75–3.0 (ready 4.75); C 3.0 (lock 4.0):
        //   3.5, 4.25; D 4.25 (lock 5.25): 4.75 locked → no cut; 5.5
        //   past. jab 100 + slam 4 × 100 + 3 × 300 → 1400, cancelled 0.
        // With immediate:
        //   B 1.5: 2.0 → cut (seg 0 lands); the lock holds to 2.5: jab
        //   2.5–2.75 (ready 4.5); C 2.75 (lock 3.75): 3.25, 4.0;
        //   D 4.0 (lock 5.0): 4.5 → cut; the lock ends at the horizon.
        //   jab 100 + slam 4 × 100 + 2 × 300 → 1100, cancelled 2.
        #[test]
        fn interrupt_immediate_cuts_inside_the_gcd_lock() {
            let slam = slam_with(r#""gcd": "1.0","#);
            let jab = r#"{ "cast_time": "0.25", "cooldown": 2.0, "gcd": "0.25",
                           "damage": { "stats": { "dmg": 50 } } }"#;
            let def = cancel_simdef(&slam, jab, BEFORE);
            let r = cancel_ev(&def, &jab_over_slam(r#""interrupt": true,"#), 5.0);
            assert_total(&r, 1400.0, "locked");
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 2);

            let rules = jab_over_slam(r#""interrupt": true, "interrupt_immediate": true,"#);
            let r = cancel_ev(&def, &rules, 5.0);
            assert_total(&r, 1100.0, "immediate");
            assert_eq!(r.actions["slam"].casts, 4);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 2);
        }

        // `interrupt_immediate` would begin a winner inside the GCD lock
        // under the default check, so it requires
        // `interrupt_before_landing`, and an interrupting rule.
        #[test]
        fn interrupt_immediate_fails_closed_without_its_preconditions() {
            let simdef: SimDef =
                serde_json::from_str(&cancel_simdef(&slam_with(""), JAB, "")).unwrap();
            let rot = |rules: &str| -> Rotation {
                serde_json::from_str(&format!(r#"{{ "rules": {rules} }}"#)).unwrap()
            };
            let e = sim_compile(
                &seg_plan(),
                &simdef,
                &rot(&jab_over_slam(
                    r#""interrupt": true, "interrupt_immediate": true,"#,
                )),
            )
            .unwrap_err();
            assert!(e.what.contains("interrupt_before_landing"), "{}", e.what);
            let before: SimDef =
                serde_json::from_str(&cancel_simdef(&slam_with(""), JAB, BEFORE)).unwrap();
            let e = sim_compile(
                &seg_plan(),
                &before,
                &rot(&jab_over_slam(r#""interrupt_immediate": true,"#)),
            )
            .unwrap_err();
            assert!(e.what.contains("needs `interrupt`"), "{}", e.what);
        }

        // --------------------------------------------------------------
        // 3 segments `[0.5 → 100, 0 → 200, 0.75 → 300]` (segment 1 is
        // instant, landing synchronously in `land_segment`'s loop), the
        // fixture's jab, `interrupt_if: "segments_done == 2"` — true
        // only right after the INSTANT segment lands. Weight 5:
        //   jab 0–0.25; A 0.25: 0.75, 0.75 (jab not ready), 1.5 → 600;
        //   B 1.5: 2.0, 2.0 → CANCELLED → 300; jab 2.0–2.25 (ready 4);
        //   C 2.25: 2.75, 2.75, 3.5 → 600;
        //   D 3.5: 4.0, 4.0 → CANCELLED → 300; jab 4.0–4.25;
        //   E 4.25: 4.75, 4.75 (not ready), 5.5 cut → 300.
        //   jab 150 + slam 2100 → 2250, cancelled 2.
        // Contrast (no interrupt): jab 0–0.25; slams 0.25, 1.5; jab
        //   2.75–3.0 (ready 4.75); slams 3.0, 4.25 (cut after 300)
        //   → jab 100 + slam 3 × 600 + 300 → 2200, cancelled 0 — also
        //   what a check skipped after synchronous segments would give.
        // --------------------------------------------------------------
        #[test]
        fn a_cancel_runs_between_synchronous_instant_segments() {
            let slam3 = r#"{ "segments": [
                 { "duration": 0.5, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0, "damage": { "stats": { "dmg": 200 } } },
                 { "duration": 0.75, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let def = cancel_simdef(slam3, JAB, "");
            let r = cancel_ev(
                &def,
                &jab_over_slam(r#""interrupt_if": "segments_done == 2","#),
                5.0,
            );
            assert_total(&r, 2250.0, "after the instant segment");
            assert_eq!(r.actions["slam"].casts, 5);
            assert_eq!(r.actions["slam"].cancelled, 2);
            assert_eq!(r.actions["jab"].casts, 3);

            let r = cancel_ev(&def, &jab_over_slam(""), 5.0);
            assert_total(&r, 2200.0, "no interrupt");
            assert_eq!(r.actions["slam"].cancelled, 0);
        }

        // The check draws no RNG, and this fixture's scanned rules read
        // nothing MC samples (crit-free, no procs): under MC (20
        // iterations) it gives EV's 1250 and a pooled `cancelled` of
        // exactly 2.
        #[test]
        fn cancels_are_identical_in_mc() {
            let def = cancel_simdef(&slam_with(""), JAB, "");
            let rules = jab_over_slam(r#""interrupt": true,"#);
            let ev = cancel_ev(&def, &rules, 5.0);
            let mc = cancel_run(
                &def,
                &rules,
                5.0,
                Mode::MonteCarlo {
                    iterations: 20,
                    seed: 7,
                },
            )
            .unwrap();
            assert_total(&mc, 1250.0, "MC");
            for name in ["slam", "jab"] {
                assert_eq!(mc.actions[name].casts, ev.actions[name].casts, "{name}");
                assert_eq!(
                    mc.actions[name].cancelled, ev.actions[name].cancelled,
                    "{name}"
                );
            }
            assert_eq!(mc.actions["slam"].cancelled, 2);
        }

        // --------------------------------------------------------------
        // A boundary AT the horizon does not cancel (the replacement
        // could not begin there).
        // Instant jab `cast_time 0, cooldown 1.75`, weight 1.75:
        //   jab 0 (50); A 0: 0.5, 1.25 (400); B 1.25: segment 0 lands
        //   AT 1.75 = the horizon (100), jab ready — but no cancel:
        //   550, jab casts 1, cancelled 0. (Cancelling there would cast
        //   the instant jab at the horizon → 600, jab casts 2,
        //   cancelled 1.)
        // Timed jab (the fixture's), weight 2: B's segment 0 lands at
        //   2.0 = the horizon → 50 + 400 + 100 = 550, cancelled 0.
        // --------------------------------------------------------------
        #[test]
        fn no_cancel_begins_a_cast_at_the_horizon() {
            let jab0 =
                r#"{ "cast_time": "0", "cooldown": 1.75, "damage": { "stats": { "dmg": 50 } } }"#;
            let rules = jab_over_slam(r#""interrupt": true,"#);
            let r = cancel_ev(&cancel_simdef(&slam_with(""), jab0, ""), &rules, 1.75);
            assert_total(&r, 550.0, "instant jab");
            assert_eq!(r.actions["jab"].casts, 1);
            assert_eq!(r.actions["slam"].cancelled, 0);

            let r = cancel_ev(&cancel_simdef(&slam_with(""), JAB, ""), &rules, 2.0);
            assert_total(&r, 550.0, "timed jab");
            assert_eq!(r.actions["slam"].casts, 2);
            assert_eq!(r.actions["slam"].cancelled, 0);
        }

        // --------------------------------------------------------------
        // The winner's COST is checked in the world it is PAID in: the
        // cast-start world, segment words 0 (its `when` alone reads the
        // boundary's). jab costs `100 - 50 * segments_done` rage (pool
        // max 160, regen 0, starts full), dmg `50 + rage` (measured at
        // its completion, after paying):
        //   jab 0–0.25 pays 100 (words 0) → 60 left; dmg 50 + 60 = 110
        //     (ready 2);
        //   slam 0.25: 0.75, 1.5; slam 1.5: 2.0 — jab ready, but its
        //     cost in the cast-start world is 100 > 60: no cancel; 2.75;
        //   slam 2.75: 3.25, 4.0 (same: no cancel); slam 4.0: 4.5,
        //     5.25 (past the horizon).
        //   jab casts 1, damage 110; slam cancelled 0; rage never < 0.
        // Contrast (the old split: afford read the boundary's
        //   `segments_done` = 1 → cost 50 ≤ 60, then begin_cast paid
        //   100): CANCEL at 2.0, rage 60 − 100 = −40; jab 2.0–2.25 dmg
        //   50 − 40 = 10 → jab casts 2, damage 120, cancelled 1.
        // --------------------------------------------------------------
        #[test]
        fn a_cancel_checks_the_winners_cost_in_the_world_it_pays_in() {
            let res = r#""resources": { "rage": { "max": "160", "regen_per_sec": "0" } },"#;
            let jab = r#"{ "cast_time": "0.25", "cooldown": 2.0,
                           "cost": { "rage": "100 - 50 * segments_done" },
                           "damage": { "stats": { "dmg": "50 + rage" } } }"#;
            let r = cancel_ev(
                &cancel_simdef(&slam_with(""), jab, res),
                &jab_over_slam(r#""interrupt": true,"#),
                5.0,
            );
            assert_eq!(r.actions["jab"].casts, 1);
            assert!(
                close(r.actions["jab"].damage, 110.0),
                "jab damage (reads rage after paying): got {}",
                r.actions["jab"].damage
            );
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["slam"].casts, 4);
            assert_total(&r, 1410.0, "cost checked at words 0");
        }

        // --------------------------------------------------------------
        // The cost half's zeroed words are RESTORED after it, so a LOWER
        // scanned rule's `when` still reads the boundary's. Rules `[nuke,
        // jab when segments_done >= 1, slam interrupt]`; nuke (cast
        // 0.25, cost 200 of a 100-max rage pool) is never affordable,
        // but has no `when`, so its cost half runs at every boundary
        // before jab's `when` is read. Fixture slam and jab, weight 5:
        //   A 0: 0.5 → CANCELLED (jab: segments_done 1, ready);
        //   jab 0.5–0.75 (ready 2.5); B 0.75: 1.25 (not ready), 2.0;
        //   C 2.0: 2.5 → CANCELLED; jab 2.5–2.75 (ready 4.5);
        //   D 2.75: 3.25, 4.0; E 4.0: 4.5 → CANCELLED; jab 4.5–4.75;
        //   F 4.75: 5.25 never lands.
        //   jab 150 + seg 0 × 5 (500) + seg 1 × 2 (600) → 1250, slam
        //   casts 5, cancelled 3, nuke never cast.
        // Contrast (words left at 0 after nuke's cost half): jab's
        //   `when` reads 0 at every boundary → slams back to back, 1600,
        //   cancelled 0.
        // --------------------------------------------------------------
        #[test]
        fn a_failed_cost_check_restores_the_boundary_words() {
            let def = format!(
                r#"{{ "resources": {{ "rage": {{ "max": "100", "regen_per_sec": "0" }} }},
                     "actions": {{ "slam": {slam}, "jab": {JAB},
                       "nuke": {{ "cast_time": "0.25", "cost": {{ "rage": 200 }},
                                  "damage": {{ "stats": {{ "dmg": 9999 }} }} }} }},
                     "damage_objective": "hit" }}"#,
                slam = slam_with("")
            );
            let r = cancel_ev(
                &def,
                r#"[ { "action": "nuke" },
                     { "action": "jab", "when": "segments_done >= 1" },
                     { "action": "slam", "interrupt": true } ]"#,
                5.0,
            );
            assert_total(&r, 1250.0, "restored words");
            assert_eq!(r.actions["slam"].casts, 5);
            assert_eq!(r.actions["slam"].cancelled, 3);
            assert_eq!(r.actions["jab"].casts, 3);
            assert_eq!(r.actions["nuke"].casts, 0);
        }

        // --------------------------------------------------------------
        // An INSTANT first segment lands inside `begin_cast`, so the
        // cancel check runs before `begin_cast` returns: the starting
        // rule must already be recorded. slam `[0 → 100, 0.5 → 300]`,
        // rules `[jab when segments_done >= 1, slam interrupt]` (jab is
        // the fixture's: cast 0.25, cooldown 2, dmg 50), weight 5. At a
        // decision `segments_done` is 0, so jab is never chosen there;
        // at slam's boundary it is 1:
        //   A 0: 0 (100) → CANCELLED; jab 0–0.25 (ready 2);
        //   B 0.25: 0.25, 0.75; C 0.75: 0.75, 1.25; D 1.25: 1.25, 1.75;
        //   E 1.75: 1.75 (ready 2: no), 2.25;
        //   F 2.25: 2.25 → CANCELLED; jab 2.25–2.5 (ready 4.25);
        //   G 2.5: 2.5, 3.0; H 3.0: 3.0, 3.5; I 3.5: 3.5, 4.0;
        //   J 4.0: 4.0 (no), 4.5; K 4.5: 4.5 → CANCELLED; jab 4.5–4.75;
        //   L 4.75: 4.75, 5.25 (past the horizon).
        //   jab 3 × 50 + seg 0 × 12 (1200) + seg 1 × 8 (B–E, G–J: 2400)
        //   → 3750, slam casts 12, cancelled 3.
        // Contrast (no interrupt): jab never cast; slams at 0, 0.5, …,
        //   4.5 → 10 × 400 = 4000, cancelled 0.
        // --------------------------------------------------------------
        #[test]
        fn a_cancel_after_an_instant_first_segment_knows_its_rule() {
            let slam = r#"{ "segments": [
                 { "duration": 0, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0.5, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let def = cancel_simdef(slam, JAB, "");
            let rules = |interrupt: &str| {
                format!(
                    r#"[ {{ "action": "jab", "when": "segments_done >= 1" }},
                         {{ "action": "slam" {interrupt} }} ]"#
                )
            };
            let r = cancel_ev(&def, &rules(r#", "interrupt": true"#), 5.0);
            assert_total(&r, 3750.0, "instant first segment");
            assert_eq!(r.actions["slam"].casts, 12);
            assert_eq!(r.actions["slam"].cancelled, 3);
            assert_eq!(r.actions["jab"].casts, 3);

            let r = cancel_ev(&def, &rules(""), 5.0);
            assert_total(&r, 4000.0, "no interrupt");
            assert_eq!(r.actions["slam"].casts, 10);
            assert_eq!(r.actions["slam"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 0);
        }

        // --------------------------------------------------------------
        // A NESTED cancel: the replacement is itself interruptible, has
        // an instant first segment, and is cancelled at the same instant
        // it began. Actions: slam `[0 → 100, 0.5 → 300]`; slam2 `[0 →
        // 1000 + apply fury (0.1 s), 0.5 → 3000]`, cooldown 100; jab =
        // the fixture's with cooldown 100. Rules `[jab when buff.fury,
        // slam2 when segments_done >= 1 (+interrupt), slam interrupt_if
        // buff.fury == 0]` — slam's gate is false at slam2's boundary,
        // so a check that consulted the OUTER rule there (the replacement
        // not yet recorded) would not cancel; debug builds also trip the
        // rule/action assert. Weight 5:
        //   t=0 decision: fury down, segments_done 0 → slam A: 0 (100);
        //     boundary: fury down, slam2 eligible → A CANCELLED; slam2
        //     begins (its rule recorded), 0 (1000) applies fury;
        //     boundary: jab eligible → slam2 CANCELLED; jab 0–0.25.
        //   0.25: fury gone, slam2 on cooldown → slams at 0.25, 0.75,
        //     …, 4.75 (10), each landing segment 0 at its start; segment
        //     1 at +0.5 for all but the last (5.25) → 9.
        //   slam 100 + 1000 + 2700 = 3800, slam2 1000, jab 50 → 4850;
        //   slam casts 11 / cancelled 1, slam2 1 / 1, jab 1.
        // Contrast (slam2 without interrupt): slam2 runs 0, 0.5 (4000);
        //   fury expired by 0.5 → slams at 0.5, …, 4.5 (9), segment 1 at
        //   1.0 … 5.0 (the horizon lands) → slam 100 + 900 + 2700 = 3700
        //   → 7700; slam2 cancelled 0, jab 0.
        // --------------------------------------------------------------
        #[test]
        fn a_replacement_can_itself_be_cancelled_at_the_same_instant() {
            let slam = r#"{ "segments": [
                 { "duration": 0, "damage": { "stats": { "dmg": 100 } } },
                 { "duration": 0.5, "damage": { "stats": { "dmg": 300 } } } ] }"#;
            let go = |slam2_interrupt: &str| {
                let def = format!(
                    r#"{{ "actions": {{
                         "slam": {slam},
                         "slam2": {{ "cooldown": 100, "segments": [
                           {{ "duration": 0, "damage": {{ "stats": {{ "dmg": 1000 }} }},
                              "effects": [ {{ "apply_buff": "fury" }} ] }},
                           {{ "duration": 0.5, "damage": {{ "stats": {{ "dmg": 3000 }} }} }} ] }},
                         "jab": {{ "cast_time": "0.25", "cooldown": 100,
                                   "damage": {{ "stats": {{ "dmg": 50 }} }} }} }},
                       "buffs": {{ "fury": {{ "duration": 0.1 }} }},
                       "damage_objective": "hit" }}"#
                );
                let rules = format!(
                    r#"[ {{ "action": "jab", "when": "buff.fury" }},
                         {{ "action": "slam2", "when": "segments_done >= 1" {slam2_interrupt} }},
                         {{ "action": "slam", "interrupt_if": "buff.fury == 0" }} ]"#
                );
                cancel_ev(&def, &rules, 5.0)
            };
            let r = go(r#", "interrupt": true"#);
            assert_total(&r, 4850.0, "nested cancel");
            assert_eq!(r.actions["slam"].casts, 11);
            assert_eq!(r.actions["slam"].cancelled, 1);
            assert_eq!(r.actions["slam2"].casts, 1);
            assert_eq!(r.actions["slam2"].cancelled, 1);
            assert_eq!(r.actions["jab"].casts, 1);

            let r = go("");
            assert_total(&r, 7700.0, "slam2 not interruptible");
            assert_eq!(r.actions["slam2"].cancelled, 0);
            assert_eq!(r.actions["jab"].casts, 0);
        }

        // --------------------------------------------------------------
        // Under MC `cancelled` is the pooled mean ROUNDED (neither floored
        // nor ceiled). A chance-0.5 on_hit proc applies `fury` (0.1 s);
        // rules `[jab when buff.fury, slam interrupt]` (fixture slam and
        // jab, weight 5), so whether a slam is cancelled at its boundary
        // depends on that landing's roll. The per-iteration counts are
        // recomputed here from the per-iteration seeds `run_monte_carlo`
        // uses (`mix_seed(seed, i)`), 4 iterations each:
        //   seed 6 → [2, 2, 1, 2], mean 1.75 → 2 (floor would give 1);
        //   seed 7 → [1, 2, 1, 1], mean 1.25 → 1 (ceil would give 2).
        // Both counts vectors are asserted, so a change to the RNG
        // stream fails here loudly rather than silently re-pinning.
        // --------------------------------------------------------------
        #[test]
        fn mc_cancelled_is_the_rounded_pooled_mean() {
            let procs = r#""procs": { "ph": { "trigger": "on_hit", "chance": "0.5",
                              "icd": 0.0, "apply_buff": "fury" } },"#;
            let def = cancel_simdef(&slam_with(""), JAB, procs);
            let rules = r#"[ { "action": "jab", "when": "buff.fury" },
                             { "action": "slam", "interrupt": true } ]"#;
            let plan = seg_plan();
            let simdef: SimDef = serde_json::from_str(&def).unwrap();
            let rotation: Rotation =
                serde_json::from_str(&format!(r#"{{ "rules": {rules} }}"#)).unwrap();
            let sp = sim_compile(&plan, &simdef, &rotation).unwrap();
            let build = seg_build(0.0);
            let scenario = fight(5.0);
            let iterations = 4u32;
            for (seed, want_iters, want_pooled) in
                [(6u64, [2u64, 2, 1, 2], 2u64), (7, [1, 2, 1, 1], 1)]
            {
                let per_iter: Vec<u64> = (0..iterations)
                    .map(|i| {
                        let rng = Pcg32::new(mix_seed(seed, u64::from(i)));
                        let scratch = SimScratch::new(&plan, &sp);
                        let mut sim =
                            Sim::new(&plan, &sp, &build, &scenario, 5.0, scratch, Some(rng))
                                .unwrap();
                        sim.run_loop().unwrap();
                        sim.into_report().actions["slam"].cancelled
                    })
                    .collect();
                assert_eq!(per_iter, want_iters, "seed {seed}: per-iteration counts");
                let r = run(
                    &plan,
                    &sp,
                    &build,
                    &scenario,
                    Mode::MonteCarlo { iterations, seed },
                )
                .unwrap();
                assert_eq!(
                    r.actions["slam"].cancelled, want_pooled,
                    "seed {seed}: pooled mean of {per_iter:?}"
                );
            }
        }
    }

    // ==================================================================
    // Slice 6: `objective.<name>` reads, evaluated at each field's
    // instant against that field's world (see `Sim::fill_objective_slots`).
    //
    // Shared fixture (the plan's "Shared test fixture"): `hct = 1 / (aps
    // * (1 + fast))`, `hit = dmg`; build aps 1, dmg 100; buff `haste`
    // drives `fast = 1` for 10 s. So `objective.hct` reads 1.0 in the
    // plain world, 0.5 once haste is up, and 0.5 under an overlay that
    // sets `aps: 2`. Against the pre-slice-6 executor every objective
    // slot reads 0, which is what each test's RED contrast names.
    // ==================================================================
    mod objective_reads {
        use super::*;
        use crate::scenario::Scenario;

        fn haste_plan() -> Plan {
            let gd: GameDef = serde_json::from_str(
                r#"{ "stats": ["aps", "dmg"], "conditions": ["fast"],
                     "pipeline": [
                       { "name": "hct", "expr": "1 / (aps * (1 + fast))" },
                       { "name": "hit", "expr": "dmg" } ],
                     "objectives": ["hit", "hct"] }"#,
            )
            .unwrap();
            plan::compile(&gd).unwrap()
        }

        fn build(aps: f64) -> BuildState {
            serde_json::from_str(&format!(
                r#"{{ "stats": {{ "aps": {aps}, "dmg": 100.0 }} }}"#
            ))
            .unwrap()
        }

        fn fight(weight: f64) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {weight} }} ] }}"#
            ))
            .unwrap()
        }

        /// `actions_and_more` is spliced in as the simdef's top-level
        /// fields (must end with a trailing comma); `haste`, `blip` and
        /// `damage_objective: "hit"` are always present.
        fn simdef(actions_and_more: &str) -> String {
            format!(
                r#"{{ {actions_and_more}
                     "buffs": {{
                       "haste": {{ "duration": 10, "conditions": {{ "fast": 1.0 }} }},
                       "blip": {{ "duration": 0.1 }} }},
                     "damage_objective": "hit" }}"#
            )
        }

        fn try_run(
            sim: &str,
            rot: &str,
            aps: f64,
            weight: f64,
            mode: Mode,
        ) -> Result<SimReport, PlanError> {
            let plan = haste_plan();
            let simdef: SimDef = serde_json::from_str(sim).unwrap();
            let rotation: Rotation = serde_json::from_str(rot).unwrap();
            let sim_plan = sim_compile(&plan, &simdef, &rotation).unwrap();
            run(&plan, &sim_plan, &build(aps), &fight(weight), mode)
        }

        fn ev(sim: &str, rot: &str, weight: f64) -> SimReport {
            try_run(sim, rot, 1.0, weight, Mode::Expected).unwrap()
        }

        const STRIKE: &str = r#"{ "rules": [ { "action": "strike" } ] }"#;

        // --------------------------------------------------------------
        // strike: cast_time "objective.hct", damage (hit = dmg = 100),
        // effects [apply_buff haste]; weight 5.5.
        //   cast 1 starts t=0 with fast 0 → hct 1 → completes 1.0 and
        //   applies haste (up to 11.0, refreshed every cast);
        //   casts 2.. start with fast 1 → hct 0.5 → complete 1.5, 2.0, …,
        //   5.5 (the horizon, drained) → 9 more.
        //   → casts 10, total 1000.
        // Contrast: cast_time "1" → completes 1..5 → casts 5, total 500.
        // RED (every objective slot 0): cast_time 0 → instant livelock.
        // --------------------------------------------------------------
        #[test]
        fn cast_time_follows_an_objective_the_sim_drives() {
            let strike = |ct: &str| {
                simdef(&format!(
                    r#""actions": {{ "strike": {{ "cast_time": "{ct}",
                         "damage": {{ "stats": {{}} }},
                         "effects": [ {{ "apply_buff": "haste" }} ] }} }},"#
                ))
            };
            let r = try_run(&strike("objective.hct"), STRIKE, 1.0, 5.5, Mode::Expected)
                .expect("objective-read cast_time must run");
            assert_eq!(r.actions["strike"].casts, 10, "{:?}", r.actions);
            assert!(
                close(r.total.total_damage, 1000.0),
                "{}",
                r.total.total_damage
            );
            let lit = ev(&strike("1"), STRIKE, 5.5);
            assert_eq!(lit.actions["strike"].casts, 5);
            assert!(close(lit.total.total_damage, 500.0));
        }

        // --------------------------------------------------------------
        // slam: one segment, duration "objective.hct", the segment's
        // damage.stats { aps: 2 } → its world reads hct = 1/2 = 0.5 s.
        // Weight 2: landings 0.5, 1.0, 1.5, 2.0 (horizon) → casts 4,
        // total 400. Under the plain build (aps 1) it would be 1.0 s →
        // landings 1.0, 2.0 → casts 2 (the plain-world mutation).
        // RED: duration 0 → every segment instant → instant livelock.
        // --------------------------------------------------------------
        #[test]
        fn a_segment_duration_reads_its_own_overlay_world() {
            let sim = simdef(
                r#""actions": { "slam": { "segments": [ { "duration": "objective.hct",
                     "damage": { "stats": { "aps": 2 } } } ] } },"#,
            );
            let r = try_run(
                &sim,
                r#"{ "rules": [ { "action": "slam" } ] }"#,
                1.0,
                2.0,
                Mode::Expected,
            )
            .expect("objective-read segment duration must run");
            assert_eq!(
                r.actions["slam"].casts, 4,
                "4 = the overlay world (aps 2 → 0.5 s); 2 = the plain build"
            );
            assert!(
                close(r.total.total_damage, 400.0),
                "{}",
                r.total.total_damage
            );
        }

        #[test]
        fn every_legal_field_reads_its_objective_world() {
            // Every field is checked before anything asserts, so one run
            // names every field that reads the wrong world.
            let mut wrong: Vec<String> = Vec::new();
            let mut check = |field: &str, got: f64, want: f64| {
                if !close(got, want) {
                    wrong.push(format!("{field}: got {got}, want {want}"));
                }
            };
            // ---- cooldown "objective.hct" -----------------------------
            // strike cast_time 0.25, damage.stats { aps: 2 } → its world
            // reads hct 0.5 → cooldown 0.5. Weight 3: starts 0, 0.5, …,
            // 2.5 → casts 6, total 600.
            // Contrast: plain world (hct 1) → starts 0, 1, 2 → 3; RED
            // (0) → every 0.25 s, starts 0..2.75 → 12.
            let sim = simdef(
                r#""actions": { "strike": { "cast_time": "0.25", "cooldown": "objective.hct",
                     "damage": { "stats": { "aps": 2 } } } },"#,
            );
            let r = ev(&sim, STRIKE, 3.0);
            check("cooldown casts", r.actions["strike"].casts as f64, 6.0);

            // ---- cost { mana: "10 * objective.hct" } --------------------
            // mana max 10, regen 1/s. strike cast_time 1, no overlay,
            // effects [haste]. Plain world, so cost = 10 × hct.
            //   t=0: fast 0 → cost 10, mana 10 → cast; mana 0.
            //   t=1: completes, haste up (fast 1); mana 1. Decision:
            //        cost NOW reads 5 → affordable at 1 + (5-1)/1 = 5.
            //   t=5: cost 5, mana 5 → cast; completes 6 (haste → 16).
            //   t=6: mana 1 → wake 10; t=10: cast; completes 11.
            //   Weight 11 → casts 3 (completions 1, 6, 11), total 300.
            // Contrast: a STALE affordability read (the cast-start value
            // 10 reused at t=1) wakes at 10, not 5 → casts 0, 10 → 2. RED
            // (0): cost 0 → a cast every second → 11.
            let sim = simdef(
                r#""resources": { "mana": { "max": "10", "regen_per_sec": "1" } },
                   "actions": { "strike": { "cast_time": "1",
                     "cost": { "mana": "10 * objective.hct" },
                     "damage": { "stats": {} },
                     "effects": [ { "apply_buff": "haste" } ] } },"#,
            );
            let r = ev(&sim, STRIKE, 11.0);
            check("cost casts", r.actions["strike"].casts as f64, 3.0);
            check("cost total", r.total.total_damage, 300.0);

            // ---- gain { mana: "10 * objective.hct" } ------------------
            // mana max 20, regen 0; strike cast_time 1, cost 10,
            // damage.stats { aps: 2 } → its world reads hct 0.5 → gain 5
            // at cast complete: net −5 per cast. 20 → (pay) 10 → (gain)
            // 15 → 5 → 10 → 0 → 5 < 10, never again → casts 3 (weight 10).
            // Contrast: plain world (gain 10, net 0) → 10 casts; RED (gain
            // 0, net −10) → 2.
            let sim = simdef(
                r#""resources": { "mana": { "max": "20", "regen_per_sec": "0" } },
                   "actions": { "strike": { "cast_time": "1", "cost": { "mana": 10 },
                     "gain": { "mana": "10 * objective.hct" },
                     "damage": { "stats": { "aps": 2 } } } },"#,
            );
            let r = ev(&sim, STRIKE, 10.0);
            check("gain casts", r.actions["strike"].casts as f64, 3.0);

            // ---- buff duration "objective.hct" ------------------------
            // strike cast_time 4, damage.stats { aps: 2 }, effects
            // [mark]; mark's duration reads the PLAIN world (hct 1), not
            // the applying cast's overlay (0.5). Weight 8: applied at 4
            // (up to 5) and at 8 (the horizon, 0 s) → uptime 1/8 = 0.125.
            // Contrast: the overlay world → 0.5/8 = 0.0625; RED → 0.
            let sim = r#"{ "actions": { "strike": { "cast_time": "4",
                       "damage": { "stats": { "aps": 2 } },
                       "effects": [ { "apply_buff": "mark" } ] } },
                     "buffs": { "mark": { "duration": "objective.hct" } },
                     "damage_objective": "hit" }"#;
            let r = ev(sim, STRIKE, 8.0);
            check("buff duration uptime", r.buffs["mark"].uptime, 0.125);

            // ---- proc chance "objective.hct / 2" ----------------------
            // on_cast proc, plain world → chance 0.5; strike cast_time 1,
            // damage.stats { aps: 2 }. Weight 10 → 10 casts; the EV
            // accumulator fires at casts 2, 4, 6, 8, 10 → 5.
            // Contrast: the cast's overlay world (0.25) → 2 (casts 4,
            // 8); RED (0) → 0.
            let sim = simdef(
                r#""actions": { "strike": { "cast_time": "1",
                     "damage": { "stats": { "aps": 2 } } } },
                   "procs": { "p": { "trigger": "on_cast", "chance": "objective.hct / 2",
                                     "apply_buff": "blip" } },"#,
            );
            let r = ev(&sim, STRIKE, 10.0);
            check("proc chance fires", r.proc_counts["p"] as f64, 5.0);

            // ---- rule when "objective.hct < 0.75" ---------------------
            // rules [big when hct < 0.75, small]; small cast_time 1,
            // applies haste; big cast_time 1, damage.stats { dmg: 1000,
            // aps: 2 }. `when` reads the PLAIN world:
            //   t=0: hct 1 → big skipped → small (100), haste at 1;
            //   t=1, t=2: hct 0.5 → big (1000 each). Weight 3:
            //   small 1, big 2, total 2100.
            // Contrast: big's overlay world (hct 0.5 at t=0) or RED (0 <
            // 0.75) → big ×3, total 3000.
            let sim = simdef(
                r#""actions": {
                     "big": { "cast_time": "1", "damage": { "stats": { "dmg": 1000, "aps": 2 } } },
                     "small": { "cast_time": "1", "damage": { "stats": {} },
                                "effects": [ { "apply_buff": "haste" } ] } },"#,
            );
            let r = ev(
                &sim,
                r#"{ "rules": [ { "action": "big", "when": "objective.hct < 0.75" },
                                { "action": "small" } ] }"#,
                3.0,
            );
            check("when small casts", r.actions["small"].casts as f64, 1.0);
            check("when big casts", r.actions["big"].casts as f64, 2.0);
            check("when total", r.total.total_damage, 2100.0);
            assert!(wrong.is_empty(), "{wrong:#?}");
        }

        // --------------------------------------------------------------
        // MC byte identity: cast_time "objective.hct" with haste never
        // applied (hct = 1 throughout) vs cast_time "1"; the plan has no
        // events (crit-free); an on_cast proc with chance 0.5 draws one
        // RNG value per cast, so an extra draw anywhere would shift every
        // later roll. 50 iterations, seed 9: the serialized reports must
        // be equal byte for byte. RED: cast_time 0 → instant livelock.
        // --------------------------------------------------------------
        #[test]
        fn objective_reads_consume_no_rng_draws() {
            let sim = |ct: &str| {
                simdef(&format!(
                    r#""actions": {{ "strike": {{ "cast_time": "{ct}",
                         "damage": {{ "stats": {{}} }} }} }},
                       "procs": {{ "p": {{ "trigger": "on_cast", "chance": "0.5",
                                         "apply_buff": "blip" }} }},"#
                ))
            };
            let mc = Mode::MonteCarlo {
                iterations: 50,
                seed: 9,
            };
            let a = try_run(&sim("objective.hct"), STRIKE, 1.0, 20.0, mc)
                .expect("objective-read cast_time must run under MC");
            let b = try_run(&sim("1"), STRIKE, 1.0, 20.0, mc).unwrap();
            assert_eq!(a.actions["strike"].casts, 20);
            assert_eq!(
                serde_json::to_string(&a).unwrap(),
                serde_json::to_string(&b).unwrap()
            );
        }

        // aps 0 → hct = 1 / 0 = inf → the cast_time read fails closed with
        // the existing cast_time error (not a NaN/inf cadence). RED: the
        // slot reads 0 → instant livelock, a different error.
        #[test]
        fn a_non_finite_objective_fails_closed_at_the_field() {
            let sim = simdef(
                r#""actions": { "strike": { "cast_time": "objective.hct",
                     "damage": { "stats": {} } } },"#,
            );
            let e = try_run(&sim, STRIKE, 0.0, 5.0, Mode::Expected).unwrap_err();
            assert!(
                e.what.contains(
                    "action `strike`: cast_time evaluated to inf (must be finite and >= 0)"
                ),
                "got: {}",
                e.what
            );
        }

        // --------------------------------------------------------------
        // Fix round 1: world pins for the fields whose earlier pins had
        // overlay == plain.
        //
        // strike: cast_time "objective.hct", damage.stats { aps: 2 }, no
        // haste → its world reads hct = 1/2 = 0.5. Weight 3: completions
        // 0.5, 1.0, …, 3.0 (horizon) → casts 6, total 600.
        // Contrast: the plain world (aps 1 → hct 1) → completions 1, 2, 3
        // → casts 3.
        // --------------------------------------------------------------
        #[test]
        fn cast_time_reads_its_actions_overlay_world() {
            let sim = simdef(
                r#""actions": { "strike": { "cast_time": "objective.hct",
                     "damage": { "stats": { "aps": 2 } } } },"#,
            );
            let r = ev(&sim, STRIKE, 3.0);
            assert_eq!(
                r.actions["strike"].casts, 6,
                "6 = the overlay world (hct 0.5); 3 = the plain build (hct 1)"
            );
            assert!(
                close(r.total.total_damage, 600.0),
                "{}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // cost { mana: "10 * objective.hct" }, strike damage.stats
        // { aps: 0.5 } → its world reads hct 2 → cost 20 (plain: 10).
        // mana max 30, regen 1/s, cast_time 12, weight 28:
        //   t=0:  mana 30 ≥ 20 → cast, pay 20 → 10.
        //   t=12: complete; mana 22 ≥ 20 → cast, pay 20 → 2.
        //   t=24: complete; mana 14 < 20 → wake at 24 + 6 = 30 (past the
        //         horizon); the wake branch marks mana starved from 24
        //         (14 < 20) → finalize closes it at 28 → time_starved 4.
        //   → casts 2, time_starved 4.
        // Contrasts (single-site mutations to the plain world, cost 10):
        //   - the AFFORD fill: at 24 mana 14 ≥ 10 → a third cast begins
        //     (completes at 36, uncounted) and nothing starves → 0;
        //   - the wake-branch REFILL: afford still says "short", but the
        //     starvation check reads cost 10 ≤ 14 → not starved → 0.
        // --------------------------------------------------------------
        #[test]
        fn decision_time_cost_reads_its_actions_overlay_world() {
            let sim = simdef(
                r#""resources": { "mana": { "max": "30", "regen_per_sec": "1" } },
                   "actions": { "strike": { "cast_time": "12",
                     "cost": { "mana": "10 * objective.hct" },
                     "damage": { "stats": { "aps": 0.5 } } } },"#,
            );
            let r = ev(&sim, STRIKE, 28.0);
            assert_eq!(r.actions["strike"].casts, 2, "{:?}", r.actions);
            assert!(
                close(r.resources["mana"].time_starved, 4.0),
                "time_starved {} (4 = decision-time cost read the overlay \
                 world, cost 20; 0 = it read the plain world, cost 10)",
                r.resources["mana"].time_starved
            );
        }

        // --------------------------------------------------------------
        // The wake-branch REFILL, with a LOWER rule whose `when` reads an
        // objective: rules [strike, other when "objective.hct > 100"].
        // Same strike as the test above (cost 10 × overlay hct 2 = 20),
        // mana max 30, regen 1/s, cast_time 12, weight 28 → casts 2 and,
        // at t=24, mana 14 < 20 → starved from 24 → time_starved 4.
        // At t=24 rule 2's `when` is evaluated AFTER strike's afford
        // check and its fill overwrites the objective region with the
        // PLAIN world (hct 1; 1 > 100 false → skipped). The wake branch
        // then re-prices strike's cost: with the refill 20 > 14 → starved
        // (4); skipping it reads the plain region → cost 10 ≤ 14 → not
        // starved → 0 (the single-rule test cannot tell: nothing
        // overwrites the region there).
        // --------------------------------------------------------------
        #[test]
        fn wake_branch_refills_after_a_later_rules_when_overwrites_the_region() {
            let sim = simdef(
                r#""resources": { "mana": { "max": "30", "regen_per_sec": "1" } },
                   "actions": {
                     "strike": { "cast_time": "12",
                       "cost": { "mana": "10 * objective.hct" },
                       "damage": { "stats": { "aps": 0.5 } } },
                     "other": { "cast_time": "1", "damage": { "stats": {} } } },"#,
            );
            let r = ev(
                &sim,
                r#"{ "rules": [ { "action": "strike" },
                                { "action": "other", "when": "objective.hct > 100" } ] }"#,
                28.0,
            );
            assert_eq!(r.actions["strike"].casts, 2, "{:?}", r.actions);
            assert_eq!(r.actions["other"].casts, 0, "{:?}", r.actions);
            assert!(
                close(r.resources["mana"].time_starved, 4.0),
                "time_starved {} (4 = the wake branch re-priced strike's cost \
                 in its overlay world; 0 = it read the lower rule's plain fill)",
                r.resources["mana"].time_starved
            );
        }

        // --------------------------------------------------------------
        // cast_time reads the POST-payment world. mana max 20, regen
        // 100/s (refills to 20 within each cast), cost { mana: 10 },
        // strike damage.stats { aps: "mana / 10" }, cast_time
        // "objective.hct" (hct = 1 / aps; no haste), weight 3.
        //   Post-payment (documented): at a cast start mana is 20, the
        //   cost leaves 10 → aps 1 → hct 1 → completions 1, 2, 3 →
        //   casts 3, total 300.
        // Contrast (the fill moved BEFORE payment): mana 20 → aps 2 → hct
        // 0.5 → completions 0.5 … 3.0 → casts 6, total 600.
        // --------------------------------------------------------------
        #[test]
        fn cast_time_overlay_sees_post_payment_resources() {
            let sim = simdef(
                r#""resources": { "mana": { "max": "20", "regen_per_sec": "100" } },
                   "actions": { "strike": { "cast_time": "objective.hct",
                     "cost": { "mana": 10 },
                     "damage": { "stats": { "aps": "mana / 10" } } } },"#,
            );
            let r = ev(&sim, STRIKE, 3.0);
            assert_eq!(
                r.actions["strike"].casts, 3,
                "3 = post-payment mana 10 (hct 1); 6 = pre-payment mana 20 (hct 0.5)"
            );
            assert!(
                close(r.total.total_damage, 300.0),
                "{}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // cooldown reads the PRE-payment world (the cost/cooldown share
        // one pre-payment fill; `cost` is necessarily pre-payment — its
        // amount is what gets paid, so only `cooldown` can be told apart
        // from a post-payment evaluation). Same resource, cost 10, cast
        // time 0.1 (literal), cooldown "objective.hct", damage.stats
        // { aps: "mana / 10" }, weight 2.4.
        //   Pre-payment (documented): mana 20 → aps 2 → cooldown 0.5;
        //   regen 100/s refills well within it → starts 0, 0.5, 1.0, 1.5,
        //   2.0 (each completing 0.1 later, all by 2.1) → casts 5.
        // Contrast (cooldown evaluated AFTER payment): mana 10 → aps 1 →
        // cooldown 1 → starts 0, 1, 2 → casts 3.
        // --------------------------------------------------------------
        #[test]
        fn cooldown_overlay_sees_pre_payment_resources() {
            let sim = simdef(
                r#""resources": { "mana": { "max": "20", "regen_per_sec": "100" } },
                   "actions": { "strike": { "cast_time": "0.1",
                     "cooldown": "objective.hct",
                     "cost": { "mana": 10 },
                     "damage": { "stats": { "aps": "mana / 10" } } } },"#,
            );
            let r = ev(&sim, STRIKE, 2.4);
            assert_eq!(
                r.actions["strike"].casts, 5,
                "5 = pre-payment mana 20 (cooldown 0.5); 3 = post-payment mana 10 (cooldown 1)"
            );
        }

        // --------------------------------------------------------------
        // gain's overlay sees `casts.<self>` one LOWER than the measured
        // overlay: gain runs before the completing cast's increment.
        // mana max 20, regen 0 (starts full), strike cast_time 1, cost
        // 10, gain { mana: "12 * objective.hct" }, damage.stats
        // { aps: "1 + casts.strike" } → hct = 1 / (1 + casts), weight 10.
        //   Pre-increment (documented): completing cast n sees casts n-1
        //   → gain 12 / n.
        //     c1: 20 → 10, +12 → 22 capped 20
        //     c2: 20 → 10, +6  → 16
        //     c3: 16 → 6,  +4  → 10
        //     c4: 10 → 0,  +3  → 3;  3 < 10 and no regen → stop: casts 4.
        // Contrast (gain after the increment: casts n → gain 12 / (n+1)):
        //     c1: 10 + 6 = 16;  c2: 6 + 4 = 10;  c3: 0 + 3 = 3 → casts 3.
        // --------------------------------------------------------------
        #[test]
        fn gain_overlay_sees_the_pre_increment_cast_count() {
            let sim = simdef(
                r#""resources": { "mana": { "max": "20", "regen_per_sec": "0" } },
                   "actions": { "strike": { "cast_time": "1", "cost": { "mana": 10 },
                     "gain": { "mana": "12 * objective.hct" },
                     "damage": { "stats": { "aps": "1 + casts.strike" } } } },"#,
            );
            let r = ev(&sim, STRIKE, 10.0);
            assert_eq!(
                r.actions["strike"].casts, 4,
                "4 = gain priced before the increment; 3 = after it"
            );
        }

        // --------------------------------------------------------------
        // A segmented action's action-level fields have no overlay: its
        // `cooldown "objective.hct"` reads the PLAIN build (hct 1) even
        // though its one segment carries damage.stats { aps: 2 } (hct
        // 0.5). Segment duration 0.25 (literal), weight 3: casts start
        // 0, 1, 2 (each landing 0.25 later) → casts 3, total 300.
        // Contrast: the segment's overlay world → cooldown 0.5 → starts
        // 0, 0.5, …, 2.5 → casts 6.
        // --------------------------------------------------------------
        #[test]
        fn segmented_action_level_fields_read_the_plain_world() {
            let sim = simdef(
                r#""actions": { "slam": { "cooldown": "objective.hct",
                     "segments": [ { "duration": 0.25,
                                     "damage": { "stats": { "aps": 2 } } } ] } },"#,
            );
            let r = ev(&sim, r#"{ "rules": [ { "action": "slam" } ] }"#, 3.0);
            assert_eq!(
                r.actions["slam"].casts, 3,
                "3 = the plain build (cooldown 1); 6 = a segment's overlay (0.5)"
            );
            assert!(
                close(r.total.total_damage, 300.0),
                "{}",
                r.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // An objective downstream of a BRANCHED stage reads its EXPECTED
        // value in Monte Carlo too. Plan: event crit (chance 0.5, factor
        // 2), branched `x = 100 * event_factors` → E[x] = 0.5·100 +
        // 0.5·200 = 150 (any one sample is 100 or 200); `hit = dmg`.
        // strike: cast_time 0.5, cooldown "objective.x / 100" = 1.5,
        // weight 6: starts 0, 1.5, 3, 4.5 → completions 0.5 … 5.0 →
        // casts 4, total 400 (hit is unbranched).
        // MC (50 iterations, seed 9) must serialize byte-identically to
        // the same MC run with the literal cooldown "1.5", and agree with
        // EV on casts and total. A sampled read (cooldown 1 or 2 per
        // cast → 3..6 casts per iteration) breaks both.
        // --------------------------------------------------------------
        #[test]
        fn objective_reads_are_expected_values_in_monte_carlo() {
            let gd: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"],
                     "events": { "crit": { "chance": "0.5", "factor": "2" } },
                     "pipeline": [
                       { "name": "x", "expr": "100 * event_factors", "branched": true },
                       { "name": "hit", "expr": "dmg" } ],
                     "objectives": ["hit", "x"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&gd).unwrap();
            let b: BuildState = serde_json::from_str(r#"{ "stats": { "dmg": 100.0 } }"#).unwrap();
            let rotation: Rotation = serde_json::from_str(STRIKE).unwrap();
            let go = |cd: &str, mode: Mode| {
                let simdef: SimDef = serde_json::from_str(&format!(
                    r#"{{ "actions": {{ "strike": {{ "cast_time": "0.5", "cooldown": "{cd}",
                           "damage": {{ "stats": {{}} }} }} }},
                         "damage_objective": "hit" }}"#
                ))
                .unwrap();
                let sp = sim_compile(&plan, &simdef, &rotation).unwrap();
                run(&plan, &sp, &b, &fight(6.0), mode).unwrap()
            };
            let mc = Mode::MonteCarlo {
                iterations: 50,
                seed: 9,
            };
            let ev = go("objective.x / 100", Mode::Expected);
            assert_eq!(ev.actions["strike"].casts, 4);
            assert!(close(ev.total.total_damage, 400.0));
            let read = go("objective.x / 100", mc);
            let lit = go("1.5", mc);
            assert_eq!(
                serde_json::to_string(&read).unwrap(),
                serde_json::to_string(&lit).unwrap(),
                "MC objective read must be the EXPECTED value (150)"
            );
            assert_eq!(read.actions["strike"].casts, ev.actions["strike"].casts);
            assert!(close(read.total.total_damage, ev.total.total_damage));
        }
    }

    // ==================================================================
    // #33 item 4, task 3 — `ev_uptime: "expected"` in the executor: the
    // EV roll log, the cached P, and the age-out event. Readers
    // (conditions, contributions, live ticks) are task 4; these pins
    // read only the buff report and the run's other outputs.
    // ==================================================================
    mod ev_uptime_exec {
        use super::*;
        use crate::scenario::Scenario;

        fn dummy(seconds: f64) -> Scenario {
            serde_json::from_str(&format!(
                r#"{{ "phases": [ {{ "name": "p", "weight": {seconds} }} ] }}"#
            ))
            .unwrap()
        }

        /// `, "ev_uptime": "expected"` or nothing — the one knob every
        /// fixture below is run both ways on.
        fn knob(expected: bool) -> &'static str {
            if expected {
                r#", "ev_uptime": "expected""#
            } else {
                ""
            }
        }

        fn compile_json(plan: &Plan, simdef_json: &str, rotation_json: &str) -> SimPlan {
            let simdef: SimDef = serde_json::from_str(simdef_json).unwrap();
            let rotation: Rotation = serde_json::from_str(rotation_json).unwrap();
            sim_compile(plan, &simdef, &rotation).unwrap()
        }

        fn run_json(
            plan: &Plan,
            simdef_json: &str,
            rotation_json: &str,
            s: f64,
            mode: Mode,
        ) -> SimReport {
            let sp = compile_json(plan, simdef_json, rotation_json);
            run(plan, &sp, &minimal_build(), &dummy(s), mode).unwrap()
        }

        const STRIKE_ROT: &str = r#"{ "rules": [ { "action": "strike" } ] }"#;

        /// `strike`: 1 s cast, damaging (`hit = dmg`), one `on_hit` proc
        /// at `chance` applying `x` (duration `d`).
        fn strike_simdef(expected: bool, chance: &str, d: f64) -> String {
            format!(
                r#"{{ "actions": {{ "strike": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                     "buffs": {{ "x": {{ "duration": {d}{} }} }},
                     "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "{chance}",
                                            "apply_buff": "x" }} }},
                     "damage_objective": "hit" }}"#,
                knob(expected)
            )
        }

        /// Runs the EV loop and hands back the `Sim` itself, for the pins
        /// that inspect the age-out bookkeeping rather than the report.
        fn ev_sim<'a>(
            plan: &'a Plan,
            sp: &'a SimPlan,
            build: &'a BuildState,
            sc: &'a Scenario,
        ) -> Sim<'a, 'a> {
            let duration = sc.phases.iter().map(|p| p.weight).sum();
            let scratch = SimScratch::new(plan, sp);
            let mut sim = Sim::new(plan, sp, build, sc, duration, scratch, None).unwrap();
            sim.run_loop().unwrap();
            sim
        }

        // --------------------------------------------------------------
        // THE HAND-WORKED PIN. 1 s casts complete at t=1..10, each an
        // on_hit roll at q = 0.5 applying `x` for D = 2.5 s.
        //
        // expected: P(s) = 1 − 0.5^(live rolls), a roll at t live on
        // (t, t+2.5]:
        //   [1,2)  one roll                       0.5    × 1 = 0.5
        //   [2,3)  two rolls                      0.75   × 1 = 0.75
        //   [k,k+1), k=3..9: three rolls for the first half second
        //          (0.875), two for the second (0.75) → mean 0.8125
        //                                         0.8125 × 7 = 5.6875
        //   ∫P = 6.9375 → uptime = avg_stacks = 0.69375, 10 rolls.
        // discrete: acc += 0.5/cast fires at casts 2,4,6,8,10, each a
        //   2.5 s window → one continuous span [2,10] → 0.8, 5 applications.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_expected_hand_worked_uptime() {
            let plan = minimal_plan();
            let exp = run_json(
                &plan,
                &strike_simdef(true, "0.5", 2.5),
                STRIKE_ROT,
                10.0,
                Mode::Expected,
            );
            let dis = run_json(
                &plan,
                &strike_simdef(false, "0.5", 2.5),
                STRIKE_ROT,
                10.0,
                Mode::Expected,
            );
            let (e, d) = (&exp.buffs["x"], &dis.buffs["x"]);
            assert!(
                close(e.uptime, 0.69375),
                "expected uptime: got {}",
                e.uptime
            );
            assert!(
                close(e.avg_stacks, 0.69375),
                "expected avg_stacks: got {}",
                e.avg_stacks
            );
            assert_eq!(e.applications, 10, "one log entry per cast");
            assert!(close(d.uptime, 0.8), "discrete uptime: got {}", d.uptime);
            assert!(
                close(d.avg_stacks, 0.8),
                "discrete avg_stacks: got {}",
                d.avg_stacks
            );
            assert_eq!(d.applications, 5, "fires at casts 2/4/6/8/10");
            // The accumulator itself is untouched: same fire count.
            assert_eq!(exp.proc_counts["spark"], 5);
            assert_eq!(dis.proc_counts["spark"], 5);
        }

        // --------------------------------------------------------------
        // q = 1 is binary: the expected report must equal the discrete
        // one, FIELD FOR FIELD (the whole serialized report). `a` (1 s,
        // cd 2) completes at 1,3,5,7,9; `b` (1 s) fills at 2,4,..,10.
        // `spark` (on_hit, chance 1, `a` only) applies `x` for D = 2, so
        // the window from `a`@1 ends EXACTLY at `a`@3's completion — an
        // age-out coincident with a CastComplete, whose order the two
        // EventOrders decide differently. `x` drives `c` AND adds +50 to
        // `bonus`, and `hit = dmg × (1 + c) × (1 + bonus/100)`, so both
        // readers feed damage and the discrete damage proves the fixture
        // really is coincident (it differs between the orders).
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_expected_q_one_equals_discrete() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"], "conditions": ["c"],
                     "buckets": { "bonus": { "fold": "sum" } },
                     "pipeline": [ { "name": "hit",
                                     "expr": "dmg * (1 + c) * (1 + bonus / 100)" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let rot = r#"{ "rules": [ { "action": "a" }, { "action": "b" } ] }"#;
            let simdef = |expected: bool, order: &str| {
                format!(
                    r#"{{ "defaults": {{ "event_order": "{order}" }},
                         "actions": {{
                           "a": {{ "cast_time": "1", "cooldown": 2, "damage": {{ "stats": {{}} }} }},
                           "b": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                         "buffs": {{ "x": {{ "duration": 2, "conditions": {{ "c": 1.0 }},
                                         "contributions": [ {{ "bucket": "bonus", "value": 50.0 }} ]{} }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "1",
                                                "actions": ["a"], "apply_buff": "x" }} }},
                         "damage_objective": "hit" }}"#,
                    knob(expected)
                )
            };
            let mut discrete_damage = Vec::new();
            for order in ["scheduled", "completions_first"] {
                let exp = run_json(&plan, &simdef(true, order), rot, 10.0, Mode::Expected);
                let dis = run_json(&plan, &simdef(false, order), rot, 10.0, Mode::Expected);
                assert_eq!(dis.actions["a"].casts, 5, "{order}");
                assert_eq!(dis.actions["b"].casts, 5, "{order}");
                assert!(
                    close(dis.buffs["x"].uptime, 0.9),
                    "{order}: up on [1,10], got {}",
                    dis.buffs["x"].uptime
                );
                assert_eq!(
                    serde_json::to_string(&exp).unwrap(),
                    serde_json::to_string(&dis).unwrap(),
                    "{order}: the whole report"
                );
                discrete_damage.push(dis.total.total_damage);
            }
            // A buffed cast is 100 × 2 × 1.5 = 300. completions_first:
            // `a`@1 unbuffed (its own application lands after its
            // damage), 2..10 buffed → 100 + 9 × 300 = 2800. scheduled:
            // each expiry from `a`@k pops before `a`@(k+2)'s completion →
            // `a`@1,3,5,7,9 unbuffed, every `b` buffed → 500 + 1500 = 2000.
            assert_eq!(discrete_damage, [2000.0, 2800.0]);
        }

        // --------------------------------------------------------------
        // The ACTION path (`apply_buff` → a q = 1 log entry), q = 1 being
        // binary: the same fixture as `..._q_one_equals_discrete` with the
        // proc removed and `a` applying `x` itself, through BOTH spellings
        // (`apply_buff: [..]` and `effects: [{apply_buff}]`). The whole
        // serialized report must match discrete under both EventOrders;
        // the discrete damage again proves the D = 2 window from `a`@k is
        // coincident with `a`@(k+2)'s completion (same 2000 / 2800).
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_expected_action_path_q_one_equals_discrete() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"], "conditions": ["c"],
                     "buckets": { "bonus": { "fold": "sum" } },
                     "pipeline": [ { "name": "hit",
                                     "expr": "dmg * (1 + c) * (1 + bonus / 100)" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let rot = r#"{ "rules": [ { "action": "a" }, { "action": "b" } ] }"#;
            let simdef = |expected: bool, order: &str, applies: &str| {
                format!(
                    r#"{{ "defaults": {{ "event_order": "{order}" }},
                         "actions": {{
                           "a": {{ "cast_time": "1", "cooldown": 2, "damage": {{ "stats": {{}} }},
                                   {applies} }},
                           "b": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                         "buffs": {{ "x": {{ "duration": 2, "conditions": {{ "c": 1.0 }},
                                         "contributions": [ {{ "bucket": "bonus", "value": 50.0 }} ]{} }} }},
                         "damage_objective": "hit" }}"#,
                    knob(expected)
                )
            };
            for applies in [
                r#""apply_buff": ["x"]"#,
                r#""effects": [ { "apply_buff": "x" } ]"#,
            ] {
                let mut discrete_damage = Vec::new();
                for order in ["scheduled", "completions_first"] {
                    let exp = run_json(
                        &plan,
                        &simdef(true, order, applies),
                        rot,
                        10.0,
                        Mode::Expected,
                    );
                    let dis = run_json(
                        &plan,
                        &simdef(false, order, applies),
                        rot,
                        10.0,
                        Mode::Expected,
                    );
                    assert_eq!(dis.actions["a"].casts, 5, "{applies} {order}");
                    assert_eq!(dis.buffs["x"].applications, 5, "{applies} {order}");
                    assert_eq!(
                        serde_json::to_string(&exp).unwrap(),
                        serde_json::to_string(&dis).unwrap(),
                        "{applies} {order}: the whole report"
                    );
                    discrete_damage.push(dis.total.total_damage);
                }
                assert_eq!(discrete_damage, [2000.0, 2800.0], "{applies}");
            }
        }

        // --------------------------------------------------------------
        // Latest-wins ORDER on one landing: the action's own application
        // (q = 1) is logged BEFORE the landing's proc rolls. `a` (1 s,
        // cd 100: cast once, completes at t=1) applies `x` and is the
        // only action `boost`/`spark` roll on (`b` is a utility filler).
        // x's D = `4 - 3 * buff.y`:
        //   1. `a`'s effect applies x with y down → D = 4, entry t_end 5,
        //      q = 1;
        //   2. on_cast `boost` (chance 1, discrete) applies y (100 s);
        //   3. on_hit `spark` (chance 0.5) rolls x with y up → D = 1,
        //      entry t_end 2, q = 0.5 — the LATER entry, so the action
        //      entry's weight drops to 1 × (1 − 0.5) = 0.5.
        // P = 1 on [1,2), 0.5 on [2,5), 0 after → ∫P = 1 + 1.5 = 2.5 over
        // 10 s: uptime 0.25, two rolls. (Mutation contrasts: applying the
        // action's effects AFTER the proc block reads y up for both, D = 1,
        // → 0.1; deleting `apply_buff`'s expected branch → 0.05.)
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_action_entry_precedes_same_landing_proc_entry() {
            let plan = minimal_plan();
            let simdef = r#"{ "actions": {
                   "a": { "cast_time": "1", "cooldown": 100, "damage": { "stats": {} },
                          "apply_buff": ["x"] },
                   "b": { "cast_time": "1" } },
                 "buffs": { "x": { "duration": "4 - 3 * buff.y", "ev_uptime": "expected" },
                            "y": { "duration": 100 } },
                 "procs": {
                   "boost": { "trigger": "on_cast", "chance": "1", "actions": ["a"],
                              "apply_buff": "y" },
                   "spark": { "trigger": "on_hit", "chance": "0.5", "actions": ["a"],
                              "apply_buff": "x" } },
                 "damage_objective": "hit" }"#;
            let rot = r#"{ "rules": [ { "action": "a" }, { "action": "b" } ] }"#;
            let r = run_json(&plan, simdef, rot, 10.0, Mode::Expected);
            assert_eq!(r.actions["a"].casts, 1);
            assert_eq!(r.buffs["x"].applications, 2, "action entry + proc entry");
            assert!(
                close(r.buffs["x"].uptime, 0.25),
                "action entry first, proc entry latest: got {}",
                r.buffs["x"].uptime
            );
        }

        // --------------------------------------------------------------
        // Review Focus 1: only the expected buff's application leaves
        // the accumulator's crossing. `spark` applies `x` AND free-casts
        // `surge` (+1 mana); `strike` costs 1 mana from a 3-mana pool
        // regenerating 0.25/s, so it starves. The fire count, the surge
        // casts (the mana gained: 1 each) and the starvation they move
        // are identical.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_other_proc_effects_unmoved() {
            let plan = minimal_plan();
            let simdef = |expected: bool| {
                format!(
                    r#"{{ "resources": {{ "mana": {{ "max": "3", "regen_per_sec": "0.25" }} }},
                         "actions": {{
                           "strike": {{ "cast_time": "1", "cost": {{ "mana": 1 }},
                                        "damage": {{ "stats": {{}} }} }},
                           "surge": {{ "cast_time": "0", "gain": {{ "mana": 1 }} }} }},
                         "buffs": {{ "x": {{ "duration": 2.5{} }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "0.5",
                             "effects": [ {{ "apply_buff": "x" }}, {{ "cast_action": "surge" }} ] }} }},
                         "damage_objective": "hit" }}"#,
                    knob(expected)
                )
            };
            let exp = run_json(&plan, &simdef(true), STRIKE_ROT, 25.0, Mode::Expected);
            let dis = run_json(&plan, &simdef(false), STRIKE_ROT, 25.0, Mode::Expected);
            assert_eq!(exp.proc_counts["spark"], dis.proc_counts["spark"]);
            assert!(dis.proc_counts["spark"] > 0);
            assert_eq!(
                exp.actions["surge"].casts, dis.actions["surge"].casts,
                "mana gained"
            );
            assert_eq!(dis.actions["surge"].casts, dis.proc_counts["spark"]);
            assert_eq!(exp.actions["strike"].casts, dis.actions["strike"].casts);
            assert_eq!(
                serde_json::to_string(&exp.resources).unwrap(),
                serde_json::to_string(&dis.resources).unwrap()
            );
            assert!(
                dis.resources["mana"].time_starved > 0.0,
                "the gains are load-bearing"
            );
            assert_eq!(exp.total.total_damage, dis.total.total_damage);
            // ...while `x` itself did move to the log.
            assert_eq!(exp.buffs["x"].applications, exp.actions["strike"].casts);
        }

        // --------------------------------------------------------------
        // Review Focus 3: a proc that never qualifies (its `actions`
        // filter names an action the rotation never casts) logs nothing
        // and schedules no age-out — uptime 0.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_never_applied_is_zero() {
            let plan = minimal_plan();
            let json = format!(
                r#"{{ "actions": {{ "strike": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }},
                                  "other": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                     "buffs": {{ "x": {{ "duration": 2.5{} }} }},
                     "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "0.5",
                                            "actions": ["other"], "apply_buff": "x" }} }},
                     "damage_objective": "hit" }}"#,
                knob(true)
            );
            let sp = compile_json(&plan, &json, STRIKE_ROT);
            let build = minimal_build();
            let sc = dummy(10.0);
            let sim = ev_sim(&plan, &sp, &build, &sc);
            assert_eq!(
                sim.age_outs_scheduled, 0,
                "no ExpectedAgeOut was ever pushed"
            );
            assert!(sim.buffs[0].log.next_age_out().is_none());
            let r = sim.into_report();
            assert_eq!(r.actions["strike"].casts, 10);
            assert_eq!(r.buffs["x"].uptime, 0.0);
            assert_eq!(r.buffs["x"].avg_stacks, 0.0);
            assert_eq!(r.buffs["x"].applications, 0);
        }

        // --------------------------------------------------------------
        // Review Focus 4: entries that end together drain in ONE
        // age-out. `b` (1 s, damaging) and `a` (instant utility, cd 2):
        // `a`@0; `b` completes at 1,2,..; `a` recasts at 2 and 4, in the
        // same instant as `b`'s completion. `spark` (on_cast, 0.5)
        // applies `x` for 1.5 s, so the cast events are
        //   t = 0 (a), 1 (b), 2 (b, a), 3 (b), 4 (b, a), 5 (b)
        // with t_ends 1.5, 2.5, 3.5 ×2, 4.5, 5.5 ×2, 6.5. The horizon is
        // 5.5, one of the doubled instants. Distinct t_ends <= 5.5:
        // 1.5, 2.5, 3.5, 4.5, 5.5 → exactly 5 live age-outs (one per
        // entry would be 7).
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_equal_t_end_drains_once() {
            let plan = minimal_plan();
            let json = format!(
                r#"{{ "actions": {{ "a": {{ "cast_time": "0", "cooldown": 2 }},
                                  "b": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                     "buffs": {{ "x": {{ "duration": 1.5{} }} }},
                     "procs": {{ "spark": {{ "trigger": "on_cast", "chance": "0.5",
                                            "apply_buff": "x" }} }},
                     "damage_objective": "hit" }}"#,
                knob(true)
            );
            let rot = r#"{ "rules": [ { "action": "a" }, { "action": "b" } ] }"#;
            let sp = compile_json(&plan, &json, rot);
            let build = minimal_build();
            let sc = dummy(5.5);
            let sim = ev_sim(&plan, &sp, &build, &sc);
            assert_eq!(
                sim.age_outs_handled, 5,
                "one live age-out per distinct t_end"
            );
            let r = sim.into_report();
            assert_eq!(r.actions["a"].casts, 3);
            assert_eq!(r.actions["b"].casts, 5);
            assert_eq!(r.buffs["x"].applications, 8);
        }

        // --------------------------------------------------------------
        // Review Focus 2: a segmented cast logs one entry PER LANDING.
        // `burst`: two 0.5 s damaging segments → landings every 0.5 s at
        // t = 0.5k, k = 1..20. on_hit q = 0.5, D = 1.2: a roll at t is
        // live on (t, t+1.2].
        //   [0.5,1.0)  one roll                   0.5  × 0.5 = 0.25
        //   [1.0,1.5)  two rolls (the first ends at 1.7)
        //                                         0.75 × 0.5 = 0.375
        //   [0.5k, 0.5k+0.5), k = 3..19: three rolls for 0.2 s (0.875),
        //          two for 0.3 s (0.75) → 0.4 per half second × 17 = 6.8
        //   ∫P = 7.425 → uptime 0.7425, 20 entries.
        // discrete: fires every 2nd landing (t = 1, 2, .., 10), 1.2 s
        //   windows → continuous [1,10] → 0.9.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_segments_log_per_landing() {
            let plan = minimal_plan();
            let simdef = |expected: bool| {
                format!(
                    r#"{{ "actions": {{ "burst": {{ "segments": [
                           {{ "duration": 0.5, "damage": {{ "stats": {{}} }} }},
                           {{ "duration": 0.5, "damage": {{ "stats": {{}} }} }} ] }} }},
                         "buffs": {{ "x": {{ "duration": 1.2{} }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "0.5",
                                                "apply_buff": "x" }} }},
                         "damage_objective": "hit" }}"#,
                    knob(expected)
                )
            };
            let rot = r#"{ "rules": [ { "action": "burst" } ] }"#;
            let exp = run_json(&plan, &simdef(true), rot, 10.0, Mode::Expected);
            let dis = run_json(&plan, &simdef(false), rot, 10.0, Mode::Expected);
            assert_eq!(exp.actions["burst"].casts, 10);
            assert_eq!(exp.buffs["x"].applications, 20, "one entry per landing");
            assert!(
                close(exp.buffs["x"].uptime, 0.7425),
                "got {}",
                exp.buffs["x"].uptime
            );
            assert!(close(exp.buffs["x"].avg_stacks, 0.7425));
            assert!(
                close(dis.buffs["x"].uptime, 0.9),
                "got {}",
                dis.buffs["x"].uptime
            );
        }

        // --------------------------------------------------------------
        // MC ignores the knob: same seed, byte-identical report.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_ignored_in_mc() {
            let plan = minimal_plan();
            let mc = Mode::MonteCarlo {
                iterations: 50,
                seed: 7,
            };
            let exp = run_json(
                &plan,
                &strike_simdef(true, "0.5", 2.5),
                STRIKE_ROT,
                10.0,
                mc,
            );
            let dis = run_json(
                &plan,
                &strike_simdef(false, "0.5", 2.5),
                STRIKE_ROT,
                10.0,
                mc,
            );
            assert_eq!(
                serde_json::to_string(&exp).unwrap(),
                serde_json::to_string(&dis).unwrap()
            );
        }

        // --------------------------------------------------------------
        // Fail closed: a non-finite chance on a proc that applies an
        // expected buff is a positioned error, not a silent log entry
        // (the accumulator would merely never cross on a NaN).
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_non_finite_chance_fails_closed() {
            let plan = minimal_plan();
            let sp = compile_json(&plan, &strike_simdef(true, "0 / 0", 2.5), STRIKE_ROT);
            let e = run(&plan, &sp, &minimal_build(), &dummy(10.0), Mode::Expected).unwrap_err();
            for needle in ["proc `spark`", "t=1", "`x`", "NaN"] {
                assert!(e.what.contains(needle), "`{needle}` in: {}", e.what);
            }
            // The discrete EV path keeps today's behavior (no check).
            let sp = compile_json(&plan, &strike_simdef(false, "0 / 0", 2.5), STRIKE_ROT);
            assert!(run(&plan, &sp, &minimal_build(), &dummy(10.0), Mode::Expected).is_ok());
        }
        // --------------------------------------------------------------
        // Fix round 1, item 1: P is the weight still IN the log — an
        // entry ending at this instant counts until its age-out pops.
        // 1 s casts, on_hit q 0.5, D 2: the entry from t=1 ends at 3,
        // exactly on the third completion. P right after each roll:
        //   t=1  0.5            t=2  0.25 + 0.5 = 0.75
        //   t=3, completions_first (the cast pops first): weights
        //        0.125 + 0.25 + 0.5 = 0.875 — the t=1 entry, × (1 − q_new),
        //        is still live (its discrete twin's instance would be too)
        //   t=3, scheduled (the age-out from t=1 pops first): 0.5 left,
        //        then the roll → 0.25 + 0.5 = 0.75
        // Mutation: P = p_at(now) (filter t_end > now) gives 0.75 at t=3
        // under completions_first.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_p_keeps_an_entry_until_its_age_out_pops() {
            let plan = minimal_plan();
            let build = minimal_build();
            let sc = dummy(4.0);
            for (order, at3) in [("completions_first", 0.875), ("scheduled", 0.75)] {
                let json = format!(
                    r#"{{ "defaults": {{ "event_order": "{order}" }},
                         "actions": {{ "strike": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                         "buffs": {{ "x": {{ "duration": 2, "ev_uptime": "expected" }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "0.5",
                                                "apply_buff": "x" }} }},
                         "damage_objective": "hit" }}"#
                );
                let sp = compile_json(&plan, &json, STRIKE_ROT);
                let sim = ev_sim(&plan, &sp, &build, &sc);
                assert_eq!(
                    sim.p_after_roll[..3],
                    [(1.0, 0.5), (2.0, 0.75), (3.0, at3)],
                    "{order}"
                );
            }
        }

        /// `hit = dmg × event_factors`, one `crit` event at chance `cc`.
        fn crit_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "cc"],
                     "events": { "crit": { "chance": "cc", "factor": "1.5" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        /// EV run, 4 s: `nova` (1 s cast, `hits` per use, `crit_rolls`
        /// spliced) completes at t=1..4; `x` lasts 100 s, so the uptime
        /// is `Σ_{k=1..3} (1 − (1 − q)^k) / 4` for a per-cast q.
        fn crit_run(cc: f64, hits: u32, crit_rolls: &str, procs: &str) -> SimReport {
            let plan = crit_plan();
            let build: BuildState =
                serde_json::from_str(&format!(r#"{{ "stats": {{ "dmg": 100.0, "cc": {cc} }} }}"#))
                    .unwrap();
            let json = format!(
                r#"{{ "actions": {{ "nova": {{ "cast_time": "1"{crit_rolls},
                         "damage": {{ "stats": {{ "hits_per_use": {hits} }} }} }} }},
                     "buffs": {{ "x": {{ "duration": 100, "ev_uptime": "expected" }} }},
                     "procs": {procs},
                     "damage_objective": "hit" }}"#
            );
            let sp = compile_json(&plan, &json, r#"{ "rules": [ { "action": "nova" } ] }"#);
            run(&plan, &sp, &build, &dummy(4.0), Mode::Expected).unwrap()
        }

        // --------------------------------------------------------------
        // Fix round 1, item 2a: a Shared on_crit + on_non_crit cast is
        // ONE entry with q = p·c₁ + (1 − p)·c₂ = 0.25·0.4 + 0.75·0.2 =
        // 0.25. uptime = (0.25 + 0.4375 + 0.578125) / 4 = 0.31640625.
        // Mutations: CritModel::None always → q 0, nothing logged;
        // folding base × w instead of base → q 0.1375.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_shared_crit_and_non_crit_fold_into_one_entry() {
            let r = crit_run(
                0.25,
                1,
                "",
                r#"{ "c": { "trigger": "on_crit", "chance": "0.4", "apply_buff": "x" },
                     "nc": { "trigger": "on_non_crit", "chance": "0.2", "apply_buff": "x" } }"#,
            );
            assert_eq!(
                r.buffs["x"].applications, 4,
                "one entry per cast, not per proc"
            );
            assert!(
                close(r.buffs["x"].uptime, 0.31640625),
                "got {}",
                r.buffs["x"].uptime
            );
        }

        // --------------------------------------------------------------
        // Fix round 1, item 2b: a per_hit on_crit proc (chance 0.5) on a
        // 2-hit cast with crit p = 0.5.
        //   Shared (crit_rolls per_cast): q = p·(1 − 0.5²) = 0.375 →
        //     uptime (0.375 + 0.609375 + 0.755859375) / 4 = 0.43505859375
        //   Independent (crit_rolls per_hit): per hit no-fire 1 − p·c =
        //     0.75 → q = 1 − 0.75² = 0.4375 →
        //     uptime (0.4375 + 0.68359375 + 0.822021484375) / 4
        //            = 0.48577880859375
        // Mutations: dropping `r.hits = n` → Shared q 0.25 (uptime
        // 0.31640625); CritModel::None always → 0 for both.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_per_hit_on_crit_conditions_on_the_crit_model() {
            let procs = r#"{ "c": { "trigger": "on_crit", "chance": "0.5", "rolls": "per_hit",
                                    "apply_buff": "x" } }"#;
            let shared = crit_run(0.5, 2, "", procs);
            assert_eq!(shared.buffs["x"].applications, 4);
            assert!(
                close(shared.buffs["x"].uptime, 0.43505859375),
                "shared: got {}",
                shared.buffs["x"].uptime
            );
            let indep = crit_run(0.5, 2, r#", "crit_rolls": "per_hit""#, procs);
            assert_eq!(indep.buffs["x"].applications, 4);
            assert!(
                close(indep.buffs["x"].uptime, 0.48577880859375),
                "independent: got {}",
                indep.buffs["x"].uptime
            );
        }

        // --------------------------------------------------------------
        // Fix round 1, item 2c: two procs (on_cast 0.5, on_hit 0.5)
        // applying `x` in one cast → ONE entry, q = 1 − 0.5·0.5 = 0.75.
        // uptime = (0.75 + 0.9375 + 0.984375) / 4 = 0.66796875.
        // Mutation: logging once per proc → 8 applications.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_two_procs_one_cast_is_one_entry() {
            let r = crit_run(
                0.0,
                1,
                "",
                r#"{ "a": { "trigger": "on_cast", "chance": "0.5", "apply_buff": "x" },
                     "b": { "trigger": "on_hit", "chance": "0.5", "apply_buff": "x" } }"#,
            );
            assert_eq!(r.buffs["x"].applications, 4, "one entry per cast");
            assert!(
                close(r.buffs["x"].uptime, 0.66796875),
                "got {}",
                r.buffs["x"].uptime
            );
        }
        // --------------------------------------------------------------
        // Fix round 1, item 3: the entry's seq is taken AT ITS ROLL (the
        // first contributor), not after the block. Procs roll in name
        // order: `a` (chance 1) applies expected `x`, then `b` (chance 1)
        // applies discrete `y`; both last 5 s, so after the one cast at
        // t=1 the heap holds x's age-out and y's `BuffExpire`, both at
        // t=6. In discrete, x's expiry (fired first) would hold the
        // smaller seq, so the age-out must too. Mutation: a fresh seq
        // after the block gives x the larger one.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_entry_seq_is_taken_at_its_roll() {
            let plan = minimal_plan();
            let json = r#"{ "actions": { "strike": { "cast_time": "1", "damage": { "stats": {} } } },
                 "buffs": { "x": { "duration": 5, "ev_uptime": "expected" },
                            "y": { "duration": 5 } },
                 "procs": { "a": { "trigger": "on_hit", "chance": "1", "apply_buff": "x" },
                            "b": { "trigger": "on_hit", "chance": "1", "apply_buff": "y" } },
                 "damage_objective": "hit" }"#;
            let sp = compile_json(&plan, json, STRIKE_ROT);
            let build = minimal_build();
            let sc = dummy(1.0);
            let sim = ev_sim(&plan, &sp, &build, &sc);
            let seq_of = |want: fn(&Event) -> bool| {
                let at6: Vec<u64> = sim
                    .heap
                    .iter()
                    .filter(|i| i.time.0 == 6.0 && want(&i.event))
                    .map(|i| i.seq)
                    .collect();
                assert_eq!(at6.len(), 1, "{at6:?}");
                at6[0]
            };
            let x_age_out = seq_of(|e| matches!(e, Event::ExpectedAgeOut { .. }));
            let y_expire = seq_of(|e| matches!(e, Event::BuffExpire { .. }));
            assert!(x_age_out < y_expire, "x {x_age_out} vs y {y_expire}");
        }

        // ==============================================================
        // Task 4: the readers. Every fixture below is Task 3's
        // hand-worked timeline unless it says otherwise: 1 s `strike`s
        // complete at t = 1..10, each an on_hit roll at q = 0.5 applying
        // `x` for D = 2.5 s, with the default `scheduled` order (no
        // age-out at a half-integer ever meets a completion).
        //
        //   P on [1,2) 0.5; [2,3) 0.75; [k,k+½) 0.875 and [k+½,k+1) 0.75
        //   for k = 3..9 → ∫₀¹⁰ P = 0.5 + 0.75 + 7 × 0.8125 = 6.9375.
        //   P read by the cast completing at t (its damage is measured
        //   BEFORE its own roll): t=1 0, t=2 0.5, t=3..10 0.75 (the
        //   entry from t−3 aged out at t−½, leaving the two from t−2 and
        //   t−1: 0.25 + 0.5).
        // discrete: fires at casts 2,4,6,8,10 → up on [2,10]; casts
        //   3..10 buffed.
        // ==============================================================

        /// `hit = dmg × (1 + bonus/100)` (a `sum` bucket); `dot = dmg/10`
        /// (= 10, a live DoT rate nothing here moves); `recently`, a
        /// condition the pipeline does not read (its report is the point).
        fn reader_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"], "conditions": ["recently"],
                     "buckets": { "bonus": { "fold": "sum" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * (1 + bonus / 100)" },
                                   { "name": "dot", "expr": "dmg / 10" } ],
                     "objectives": ["hit", "dot"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        /// The timeline above, with `x_extra` (each field with a LEADING
        /// comma) spliced into `x`, and an optional `rest` of top-level
        /// fields (each with a trailing comma).
        fn reader_simdef(
            expected: bool,
            chance: &str,
            d: f64,
            x_extra: &str,
            rest: &str,
        ) -> String {
            format!(
                r#"{{ {rest}
                     "actions": {{ "strike": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }} }},
                     "buffs": {{ "x": {{ "duration": {d}{x_extra}{} }} }},
                     "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "{chance}",
                                            "apply_buff": "x" }} }},
                     "damage_objective": "hit" }}"#,
                knob(expected)
            )
        }

        fn scenario(json: &str) -> Scenario {
            serde_json::from_str(json).unwrap()
        }

        /// One phase of 10 s with `recently` statically up 20%.
        const STATIC_02: &str =
            r#"{ "phases": [ { "name": "p", "weight": 10, "uptimes": { "recently": 0.2 } } ] }"#;

        fn reader_run(expected: bool, x_extra: &str, sc: &str) -> SimReport {
            let plan = reader_plan();
            let sp = compile_json(
                &plan,
                &reader_simdef(expected, "0.5", 2.5, x_extra, ""),
                STRIKE_ROT,
            );
            run(&plan, &sp, &minimal_build(), &scenario(sc), Mode::Expected).unwrap()
        }

        const DRIVES_RECENTLY: &str = r#", "conditions": { "recently": 1.0 }"#;

        // --------------------------------------------------------------
        // condition = P·v + (1 − P)·static: ∫ = 6.9375 + 0.2 × (10 −
        // 6.9375) = 7.55 → 0.755. discrete: 8 + 0.2 × 2 = 8.4 → 0.84.
        // Mutation: dropping the (1 − P)·static term → 0.69375.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_condition_blends_with_static() {
            let exp = reader_run(true, DRIVES_RECENTLY, STATIC_02);
            let dis = reader_run(false, DRIVES_RECENTLY, STATIC_02);
            let (e, d) = (
                exp.condition_uptime["recently"],
                dis.condition_uptime["recently"],
            );
            assert!(close(e, 0.755), "expected: got {e}");
            assert!(close(d, 0.84), "discrete: got {d}");
        }

        // --------------------------------------------------------------
        // Review Focus 5: the blend re-reads the static uptime when the
        // PHASE moves, with P unchanged. Static 0.2 on [0,5), 0.6 on
        // [5,10). ∫P splits 2.875 (0.5 + 0.75 + 2 × 0.8125) / 4.0625.
        //   [0,5):  0.2 × 5 + 0.8 × 2.875  = 3.3
        //   [5,10): 0.6 × 5 + 0.4 × 4.0625 = 4.625
        //   → 7.925 / 10 = 0.7925.
        // A blend frozen at the old static (0.2) would give 0.755.
        // discrete: [0,5) 3 + 0.2 × 2 = 3.4, [5,10) 5 → 0.84.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_condition_reblends_at_phase_boundary() {
            let sc = r#"{ "phases": [
                { "name": "a", "weight": 5, "uptimes": { "recently": 0.2 } },
                { "name": "b", "weight": 5, "uptimes": { "recently": 0.6 } } ] }"#;
            let exp = reader_run(true, DRIVES_RECENTLY, sc);
            let dis = reader_run(false, DRIVES_RECENTLY, sc);
            let (e, d) = (
                exp.condition_uptime["recently"],
                dis.condition_uptime["recently"],
            );
            assert!(close(e, 0.7925), "expected: got {e}");
            assert!(close(d, 0.84), "discrete: got {d}");
        }

        const ADDS_BONUS: &str = r#", "contributions": [ { "bucket": "bonus", "value": 100.0 } ]"#;

        // --------------------------------------------------------------
        // contribution value × P: each cast's damage is 100 × (1 + P)
        // at its completion. Per-cast P 0, 0.5, 0.75 × 8 →
        //   100 × (10 + 0.5 + 6) = 1650.
        // discrete: casts 3..10 at 200 → 100 × 2 + 200 × 8 = 1800.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_contribution_scales_by_p() {
            let exp = reader_run(true, ADDS_BONUS, STATIC_02);
            let dis = reader_run(false, ADDS_BONUS, STATIC_02);
            assert!(
                close(exp.total.total_damage, 1650.0),
                "expected: got {}",
                exp.total.total_damage
            );
            assert!(
                close(dis.total.total_damage, 1800.0),
                "discrete: got {}",
                dis.total.total_damage
            );
        }

        // --------------------------------------------------------------
        // live tick_objective rate × P: x's DoT is 10 × ∫P = 69.375.
        // discrete: 10 × 8 = 80. The casts add their plain 1000.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_live_tick_scales_by_p() {
            let dot = r#", "tick_objective": { "objective": "dot" }"#;
            let exp = reader_run(true, dot, STATIC_02);
            let dis = reader_run(false, dot, STATIC_02);
            let (e, d) = (exp.buffs["x"].damage, dis.buffs["x"].damage);
            assert!(close(e, 69.375), "expected: got {e}");
            assert!(close(d, 80.0), "discrete: got {d}");
            assert!(close(exp.total.total_damage, 1069.375));
        }

        // --------------------------------------------------------------
        // Ledger 4: q == 0 (chance 0) is "never applied": no roll is
        // logged, no age-out is ever pushed, the condition reads the
        // static uptime, and the contribution is absent (plain 1000).
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_q_zero_is_never_applied() {
            let plan = reader_plan();
            let x = format!("{DRIVES_RECENTLY}{ADDS_BONUS}");
            let sp = compile_json(&plan, &reader_simdef(true, "0", 2.5, &x, ""), STRIKE_ROT);
            let build = minimal_build();
            let sc = scenario(STATIC_02);
            let sim = ev_sim(&plan, &sp, &build, &sc);
            assert_eq!(sim.age_outs_scheduled, 0);
            let r = sim.into_report();
            assert_eq!(r.actions["strike"].casts, 10);
            assert_eq!(r.buffs["x"].applications, 0);
            assert_eq!(r.buffs["x"].uptime, 0.0);
            assert_eq!(r.condition_uptime["recently"], 0.2);
            assert_eq!(r.total.total_damage, 1000.0);
        }

        // --------------------------------------------------------------
        // Ledger 3, at reader level: under completions_first a cast
        // completing at the instant an entry ends pops BEFORE that
        // entry's age-out and must still see its weight. 1 s strikes,
        // on_hit q 0.5, D 2 (the entry from t ends at t+2, exactly on a
        // completion), +100 bonus, horizon 4. P read by each cast:
        //   completions_first: t=1 0, t=2 0.5, t=3 0.25 + 0.5 = 0.75
        //     (the t=1 entry is still live), t=4 0.75 (after t=3's roll
        //     0.125 + 0.25 + 0.5, the t=1 age-out leaves 0.75; the t=2
        //     entry is again still live at t=4)
        //     → 100 + 150 + 175 + 175 = 600
        //   scheduled: the age-out pops first at t=3 and t=4 → 0.5 each
        //     → 100 + 150 + 150 + 150 = 550
        // Mutation: ExpectedAgeOut outranking CastComplete under
        // completions_first → 550 there.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_coincident_cast_reads_the_ending_entry() {
            let plan = reader_plan();
            for (order, want) in [("completions_first", 600.0), ("scheduled", 550.0)] {
                let rest = format!(r#""defaults": {{ "event_order": "{order}" }},"#);
                let sp = compile_json(
                    &plan,
                    &reader_simdef(true, "0.5", 2.0, ADDS_BONUS, &rest),
                    STRIKE_ROT,
                );
                let r = run(&plan, &sp, &minimal_build(), &dummy(4.0), Mode::Expected).unwrap();
                assert_eq!(r.actions["strike"].casts, 4, "{order}");
                assert!(
                    close(r.total.total_damage, want),
                    "{order}: got {}",
                    r.total.total_damage
                );
            }
        }

        // --------------------------------------------------------------
        // Ledger 2 (M8): an age-out RESCHEDULED from the age-out handler
        // keeps its entry's stored seq. q = 1, so `expected` must equal
        // `discrete` field for field.
        //   `a` (1 s, only while casts.a < 2) completes at 1 and 2, each
        //   applying `x` (chance 1, D 2): entries end at 3 (seq s₁) and 4
        //   (seq s₂). `b` (2 s) starts at 2 — AFTER a@2's roll, so its
        //   completion at 4 holds seq s_b > s₂ — and completes at 4, 6.
        //   At t=3 the age-out drops the (zero-weight) t=1 entry and
        //   reschedules at 4: THAT push is the one under test (at a@2's
        //   roll the head did not move, so nothing was pushed then).
        //   discrete: a@2's refresh pushed x's BuffExpire at 4 with a seq
        //   below s_b, so under `scheduled` it pops first and b@4 is
        //   unbuffed; under completions_first b@4 pops first, buffed.
        //   hit = dmg × (1 + c): a@1 100, a@2 200, b@4 100 | 200, b@6 100
        //   → scheduled 500, completions_first 600.
        // Mutation: a fresh seq on the reschedule (> s_b) → under
        // `scheduled` b@4 is buffed: 600 ≠ 500.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_rescheduled_age_out_keeps_the_stored_seq() {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg"], "conditions": ["c"],
                     "pipeline": [ { "name": "hit", "expr": "dmg * (1 + c)" } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            let plan = plan::compile(&def).unwrap();
            let rot = r#"{ "rules": [ { "action": "a", "when": "casts.a < 2" },
                                      { "action": "b" } ] }"#;
            let simdef = |expected: bool, order: &str| {
                format!(
                    r#"{{ "defaults": {{ "event_order": "{order}" }},
                         "actions": {{
                           "a": {{ "cast_time": "1", "damage": {{ "stats": {{}} }} }},
                           "b": {{ "cast_time": "2", "damage": {{ "stats": {{}} }} }} }},
                         "buffs": {{ "x": {{ "duration": 2, "conditions": {{ "c": 1.0 }}{} }} }},
                         "procs": {{ "spark": {{ "trigger": "on_hit", "chance": "1",
                                                "actions": ["a"], "apply_buff": "x" }} }},
                         "damage_objective": "hit" }}"#,
                    knob(expected)
                )
            };
            let mut discrete_damage = Vec::new();
            for order in ["scheduled", "completions_first"] {
                let exp = run_json(&plan, &simdef(true, order), rot, 6.0, Mode::Expected);
                let dis = run_json(&plan, &simdef(false, order), rot, 6.0, Mode::Expected);
                assert_eq!(dis.actions["a"].casts, 2, "{order}");
                assert_eq!(dis.actions["b"].casts, 2, "{order}");
                assert_eq!(
                    serde_json::to_string(&exp).unwrap(),
                    serde_json::to_string(&dis).unwrap(),
                    "{order}"
                );
                discrete_damage.push(dis.total.total_damage);
            }
            assert_eq!(discrete_damage, [500.0, 600.0]);
        }

        // --------------------------------------------------------------
        // Ledger 5: the equal-P transaction skip IS observable, through
        // a resource whose `max` reads `time` (max/regen are evaluated
        // only at a refold). q = 1 every second keeps P bit-exactly 1
        // from t=1 on (older weights × 0), so every later roll and every
        // age-out (of a zero-weight entry) leaves P unchanged; the
        // discrete twin's refreshes likewise move no count and refold
        // nothing. Both refold once, at t=1 → max = 1. Nothing spends
        // `mana`; amount 0 (= max at t=0). The pinned 9 holds under
        // EITHER resource-settle accounting: settled once at the end with
        // the t=1 max, regen 1/s hits max 1 at t=1 and sits capped for
        // 9 s; settled at the t=1 refold against the OLD max 0 it is
        // capped for that first second, then refills to 1 by t=2 and
        // sits capped for the remaining 8 s, again 9 (see ROADMAP:
        // `flush_before_change` never settles resources).
        // Mutation: no skip → a refold at every roll/age-out, the last
        // at t=10 (max 10) → time_capped 0.
        // --------------------------------------------------------------
        #[test]
        fn ev_uptime_equal_p_skips_the_refold() {
            let plan = reader_plan();
            let rest = r#""resources": { "mana": { "max": "time", "regen_per_sec": "1" } },"#;
            let mut capped = Vec::new();
            for expected in [true, false] {
                let sp = compile_json(
                    &plan,
                    &reader_simdef(expected, "1", 2.5, "", rest),
                    STRIKE_ROT,
                );
                let r = run(&plan, &sp, &minimal_build(), &dummy(10.0), Mode::Expected).unwrap();
                capped.push(r.resources["mana"].time_capped);
            }
            assert_eq!(capped, [9.0, 9.0], "[expected, discrete]");
        }

        // --------------------------------------------------------------
        // EV/MC REGRESSION: the #33 item 4 shape. `shot` (0.33 s cast,
        // one hit) on a branched plan with crit p = 0.23; an `on_crit`
        // proc at chance 1 applies `buff` (D = 4) on every crit, over a
        // 300 s fight (~909 casts).
        //
        // Steady state: a cast applies at q = 0.23, and about 4 / 0.33 =
        // 12.12 rolls are live at once, so the buff is down only when
        // all of them missed: P = 1 − 0.77^12.12 ~ 0.958. The 300 s mean
        // sits a little under it (the ramp-up; the hand-worked 0.69375
        // pin above is the same math at small scale).
        //
        // DISCRETE EV accumulates 0.23 of an application per cast: one
        // every 4.35 casts = 1.43 s, always inside the previous 4 s
        // window, so it reports ~1.0 where MC says ~0.958.
        // The test pins: expected is inside 3σ of MC's mean (σ from the
        // per-iteration spread of 200 single-iteration runs, / √2000;
        // observed: MC 0.95375, expected 0.95375, band ±0.0011, discrete
        // 0.9945), the discrete number is outside that band, and expected
        // sits within 0.01 under the closed-form steady state.
        // --------------------------------------------------------------
        fn regression_simdef(expected: bool) -> String {
            format!(
                r#"{{ "actions": {{ "shot": {{ "cast_time": "0.33",
                         "damage": {{ "stats": {{}} }} }} }},
                     "buffs": {{ "buff": {{ "duration": 4{} }} }},
                     "procs": {{ "p": {{ "trigger": "on_crit", "chance": "1",
                                        "apply_buff": "buff" }} }},
                     "damage_objective": "hit" }}"#,
                knob(expected)
            )
        }

        fn regression_plan() -> Plan {
            let def: GameDef = serde_json::from_str(
                r#"{ "stats": ["dmg", "cc"],
                     "events": { "crit": { "chance": "cc", "factor": "1.5" } },
                     "pipeline": [ { "name": "hit", "expr": "dmg * event_factors",
                                     "branched": true } ],
                     "objectives": ["hit"] }"#,
            )
            .unwrap();
            plan::compile(&def).unwrap()
        }

        #[test]
        fn ev_and_mc_agree_on_expected_uptime_regression() {
            let plan = regression_plan();
            let build: BuildState =
                serde_json::from_str(r#"{ "stats": { "dmg": 100.0, "cc": 0.23 } }"#).unwrap();
            let rot = r#"{ "rules": [ { "action": "shot" } ] }"#;
            let fight = dummy(300.0);
            let uptime = |expected: bool, mode: Mode| {
                let sp = compile_json(&plan, &regression_simdef(expected), rot);
                run(&plan, &sp, &build, &fight, mode).unwrap().buffs["buff"].uptime
            };

            let mc_n = 2_000u32;
            let mc = uptime(
                false,
                Mode::MonteCarlo {
                    iterations: mc_n,
                    seed: 20261127,
                },
            );
            // Per-iteration spread: single-iteration runs on 200 seeds.
            let sp = compile_json(&plan, &regression_simdef(false), rot);
            let samples: Vec<f64> = (1..=200u64)
                .map(|seed| {
                    run(
                        &plan,
                        &sp,
                        &build,
                        &fight,
                        Mode::MonteCarlo {
                            iterations: 1,
                            seed,
                        },
                    )
                    .unwrap()
                    .buffs["buff"]
                        .uptime
                })
                .collect();
            let mean = samples.iter().sum::<f64>() / samples.len() as f64;
            let sd = (samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>()
                / samples.len() as f64)
                .sqrt();
            let band = 3.0 * sd / (mc_n as f64).sqrt();

            let expected = uptime(true, Mode::Expected);
            let discrete = uptime(false, Mode::Expected);
            assert!(
                (expected - mc).abs() <= band,
                "expected {expected} vs MC mean {mc} (3σ band {band})"
            );
            assert!(
                (discrete - mc).abs() > band,
                "discrete {discrete} should be outside MC {mc} ± {band}"
            );
            // The numbers the guide quotes (chapter 7, "Buffs that depend
            // on luck"): discrete ~0.99, expected and MC ~0.954.
            assert!(
                (discrete - 0.9945).abs() < 0.001,
                "discrete reports ~0.99, got {discrete}"
            );
            assert!(
                (expected - 0.9538).abs() < 0.0005 && (mc - 0.9538).abs() < 0.0015,
                "expected {expected} and MC {mc} both ~0.954"
            );
            let steady = 1.0 - 0.77f64.powf(4.0 / 0.33);
            assert!(
                (steady - 0.958).abs() < 0.001,
                "closed form is ~0.958, got {steady}"
            );
            assert!(
                (expected - steady).abs() < 0.01 && expected < steady,
                "expected {expected} should sit just under the steady state {steady}"
            );
            // The guide's derived figures, read off the DISCRETE EV report:
            // one application every 4.35 casts (1 / 0.23), every 1.43 s
            // (× 0.33 s), and 4 / 0.33 = 12.1 rolls live in a window.
            let dis = run(
                &plan,
                &compile_json(&plan, &regression_simdef(false), rot),
                &build,
                &fight,
                Mode::Expected,
            )
            .unwrap();
            let casts = dis.actions["shot"].casts as f64;
            let apps = dis.buffs["buff"].applications as f64;
            let per_app = casts / apps;
            assert!(
                (per_app - 4.35).abs() < 0.01,
                "one application per ~4.35 casts, got {per_app} ({casts}/{apps})"
            );
            assert!(
                (per_app * 0.33 - 1.43).abs() < 0.01,
                "~1.43 s between applications, got {}",
                per_app * 0.33
            );
            let live: f64 = 4.0 / 0.33;
            assert!((live - 12.1).abs() < 0.05, "~12.1 live rolls, got {live}");
        }
    }

    // ==================================================================
    // `extend_buff` keeps the one-live-expiry invariant: each extension
    // bumps the buff's generation, so the `BuffExpire` it supersedes is
    // stale (its sweep is a no-op that does not reschedule) and exactly
    // one pending event matches the live generation.
    // ==================================================================
    mod extend_buff_exec {
        use super::*;
        use crate::scenario::Scenario;

        /// `mark` (cd 100) applies a 2.5 s `charge` at 0; `lengthen` (cd 2)
        /// extends it by 10 at 1, 3 and 5; `strike` fills 2, 4, 6 (1 s
        /// GCD). The fight ends at 6.5, so the charge (expiry 2.5 + 3 × 10
        /// = 32.5) is still up and its expiries are left on the heap.
        /// Mutation: dropping the generation bump leaves every superseded
        /// expiry live (the original fires at 2.5, matches, and
        /// reschedules) — 4 matching events (12.5, 22.5, 32.5, 12.5), not 1.
        #[test]
        fn repeated_extensions_leave_one_live_expiry() {
            let plan = minimal_plan();
            let simdef: SimDef = serde_json::from_str(
                r#"{ "defaults": { "gcd": 1 }, "actions": {
                       "mark": { "cast_time": "0", "cooldown": 100,
                                 "effects": [ { "apply_buff": "charge" } ] },
                       "lengthen": { "cast_time": "0", "cooldown": 2,
                                     "effects": [ { "extend_buff": { "buff": "charge", "by": 10 } } ] },
                       "strike": { "cast_time": "0", "damage": { "stats": {} } } },
                     "buffs": { "charge": { "duration": 2.5 } },
                     "damage_objective": "hit" }"#,
            )
            .unwrap();
            let rotation: Rotation = serde_json::from_str(
                r#"{ "rules": [ { "action": "mark" }, { "action": "lengthen" },
                                { "action": "strike" } ] }"#,
            )
            .unwrap();
            let sp = sim_compile(&plan, &simdef, &rotation).unwrap();
            let build = minimal_build();
            let sc: Scenario =
                serde_json::from_str(r#"{ "phases": [ { "name": "p", "weight": 6.5 } ] }"#)
                    .unwrap();
            let scratch = SimScratch::new(&plan, &sp);
            let mut sim = Sim::new(&plan, &sp, &build, &sc, 6.5, scratch, None).unwrap();
            sim.run_loop().unwrap();

            assert_eq!(sim.buffs[0].instances.len(), 1);
            assert_eq!(sim.buffs[0].instances[0].expire_at, 32.5);
            let live_gen = sim.buffs[0].generation;
            let live: Vec<f64> = sim
                .heap
                .iter()
                .filter_map(|i| match i.event {
                    Event::BuffExpire {
                        buff: 0,
                        generation,
                    } if generation == live_gen => Some(i.time.0),
                    _ => None,
                })
                .collect();
            assert_eq!(live, [32.5], "exactly one live BuffExpire");
        }
    }
}
