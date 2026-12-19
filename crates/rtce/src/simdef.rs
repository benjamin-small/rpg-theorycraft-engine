//! SimDef — the game's SEQUENCING config: resources, actions, buffs, and
//! procs, plus the per-hit objective the timeline simulator accumulates.
//! Sits BESIDE the `GameDef`/`Plan` — nothing in `plan.rs` changes.
//! `sim::compile` turns a `SimDef` (with a `Rotation`) into a `SimPlan`;
//! see that module for the compiled form and the extended symbol space.

use crate::build::Contribution;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The game's SEQUENCING config, as data: resource/action/buff/proc
/// registries plus the `Plan` objective the sim accumulates per hit.
/// Compiled once (together with a [`Rotation`]) by `sim::compile`.
///
/// # Unknown keys (P8a)
///
/// Every struct on this config surface collects keys it does not declare
/// into a public `extra` field (serde flatten), and `sim::compile` fails
/// closed on any collected key that does not start with `_` — a
/// positioned error naming the key, the entity it sits on, and the
/// nearest real field ("unknown field `tick_objectiv` on buff `poison` —
/// did you mean `tick_objective`?"). Keys starting with `_` are the
/// documented ANNOTATION NAMESPACE (`_source`, `_scope`, …): accepted at
/// every nesting level and carried through serde round-trips, so a
/// config's provenance notes survive a load-and-save.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SimDef {
    /// Package-wide semantic defaults — the P8 trio `measure` /
    /// `event_order` / `proc_rolls`; see [`SimDefaults`]. Omitted = every
    /// knob at its 0.3.0-behavior value, which is what every
    /// 0.2.0/0.3.0 config gets without naming the block.
    #[serde(default, skip_serializing_if = "SimDefaults::is_vacuous")]
    pub defaults: SimDefaults,
    /// Resource registry (mana, spirit, …), by name.
    #[serde(default)]
    pub resources: BTreeMap<String, ResourceDef>,
    /// Action registry (casts the rotation can choose), by name.
    #[serde(default)]
    pub actions: BTreeMap<String, ActionDef>,
    /// Buff/debuff registry (timed contribution/condition windows), by
    /// name.
    #[serde(default)]
    pub buffs: BTreeMap<String, BuffDef>,
    /// Proc registry (chance-triggered effects), by name.
    #[serde(default)]
    pub procs: BTreeMap<String, ProcDef>,
    /// Swing-timer registry (auto-attacks), by name: each free-casts an
    /// action on its own repeating clock, beside the rotation. See
    /// [`SwingDef`].
    ///
    /// # Default
    ///
    /// Empty: no swings, and nothing changes for any config without the
    /// key (no event, no RNG draw).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub swings: BTreeMap<String, SwingDef>,
    /// Name of the `Plan` objective the sim accumulates as
    /// `damage_objective × hits` on every completed damaging cast.
    pub damage_objective: String,
    /// Unknown keys collected at parse — see the type-level "Unknown
    /// keys" section: `_`-prefixed annotations survive round-trips here;
    /// anything else fails closed at `sim::compile`.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SimDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "defaults",
        "resources",
        "actions",
        "buffs",
        "procs",
        "swings",
        "damage_objective",
    ];
}

/// Package-wide semantic defaults — the P8 `defaults` block. Each field
/// is a small named enum whose default value reproduces the 0.3.0
/// behavior exactly, so an omitted block (every 0.2.0/0.3.0 config) is a
/// provable no-op; naming a field changes ONE semantic knob for the whole
/// `SimDef`, and per-entity overrides (e.g. [`ActionDef::measure`]) win
/// over it.
///
/// P8e's `proc_rolls` completed the phase's planned trio; the block is
/// the intended home for every future knob of this kind.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SimDefaults {
    /// The instant a cast's world is measured at, for every action that
    /// does not override it — see [`Measure`] for the full semantics.
    /// Defaults to [`Measure::CastComplete`], the 0.3.0 behavior.
    #[serde(default)]
    pub measure: Measure,
    /// The order coincident queue events resolve in, for the WHOLE run —
    /// see [`EventOrder`] for the full semantics. Defaults to
    /// [`EventOrder::Scheduled`], the 0.3.0 behavior. SimDef-global by
    /// design: there is deliberately no per-entity override (the type's
    /// docs say why a per-spell tie-break would be incoherent).
    #[serde(default)]
    pub event_order: EventOrder,
    /// How a proc's chance is rolled against a damaging cast's hits, for
    /// every proc that does not override it — see [`ProcRolls`] for the
    /// full semantics (the hit-trigger scope, the ICD-at-one-instant
    /// rule, the once-per-cast chance evaluation). Defaults to
    /// [`ProcRolls::PerCast`], the long-standing one-roll-per-cast
    /// behavior.
    ///
    /// This is ALSO the default for [`ActionDef::crit_rolls`] (how a
    /// damaging cast's crit is SAMPLED in Monte Carlo): an action that
    /// omits `crit_rolls` inherits this value, so `per_hit` here makes
    /// every action sample its crit per hit.
    #[serde(default)]
    pub proc_rolls: ProcRolls,
    /// The global cooldown (GCD) every action that does not override it
    /// triggers when its cast BEGINS, in seconds: a lock during which no
    /// other GCD-bound action may begin. Literal or expression (see
    /// [`NumOrExpr`]), e.g. WoW's haste-scaled
    /// `"max(0.75, 1.5 / (1 + haste / 100))"`.
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = no global cooldown at all — the pre-GCD
    /// behavior, byte-identical for every config that names neither this
    /// field nor [`ActionDef::gcd`]. The resolution per action is
    /// `action.gcd ?? defaults.gcd ?? none`.
    ///
    /// # Evaluation instant
    ///
    /// AT CAST START, in the same pre-payment world as `cost` and
    /// `cooldown` (a resource read sees the amount BEFORE this cast
    /// spends it). Must be finite and `>= 0`; anything else fails closed
    /// naming the action. Evaluated per cast, so a haste buff that lands
    /// mid-fight shortens every GCD begun after it.
    ///
    /// # Interactions
    ///
    /// - **GCD-bound vs off-GCD.** An action is GCD-BOUND when its
    ///   resolved value is present and not the literal `0`. A GCD-bound
    ///   action may not begin while the lock is held, and arms it (to
    ///   `now + gcd`) when it begins. An off-GCD action (resolved absent,
    ///   or literal `0`) ignores the lock entirely: it neither waits for
    ///   it nor arms it, so it can be woven inside another action's GCD
    ///   at the same instant. An EXPRESSION that happens to evaluate to
    ///   `0` is still GCD-bound — it waits for a held lock, then arms a
    ///   zero-length one.
    /// - **`cast_time`.** The lock runs CONCURRENTLY with the cast, from
    ///   its start: the actor is busy until `max(cast end, GCD end)` for
    ///   the next GCD-bound action. A cast longer than the GCD is paced
    ///   by its cast time; a shorter one (an instant) leaves the actor
    ///   waiting out the lock. Effects still land at cast completion.
    /// - **Rotation priority.** A GCD-bound rule blocked by the lock is
    ///   skipped like one on cooldown, so a LOWER-ranked off-GCD rule can
    ///   fire during the lock; the decision re-runs when the lock ends.
    /// - **Segments** ([`ActionDef::segments`]): a segmented cast arms the
    ///   lock once, at its start, like any other cast.
    /// - **Player cancels** (`Rule::interrupt`): the replacement cast is
    ///   gated by the lock like any decision, and a cancel never refunds
    ///   the cancelled cast's GCD.
    /// - **Free casts** (a proc's `cast_action`): never gated and never
    ///   arming, whatever either action's `gcd` says — a free cast is not
    ///   a decision of the rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcd: Option<NumOrExpr>,
    /// The re-decision interval, in seconds, while the actor is BUSY: a
    /// cast is in flight, or the GCD lock is held. Every `poll` seconds
    /// the rotation is decided again, so an off-GCD rule (or a
    /// [`Rule::while_casting`] one) whose `when` turns true with the
    /// passage of time alone — `cast_remaining < 0.2`, say — fires within
    /// one interval of turning true, the way SimulationCraft polls its
    /// off-GCD actions.
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = no polling: decisions run only after queue
    /// events, the pre-poll behavior, byte-identical for every config
    /// that does not name it.
    ///
    /// # Evaluation instant
    ///
    /// A plain finite number `> 0`, read at compile time (anything else
    /// fails closed there). A poll is scheduled after a decision that
    /// leaves the actor busy, `poll` seconds later, when none is already
    /// pending; it is a queue event of the rest class (see
    /// [`EventOrder`]) that resolves nothing itself, and the decision
    /// after it is the ordinary one. Polls draw no RNG.
    ///
    /// # Interactions
    ///
    /// - **What a poll can start.** Mid-cast, only `while_casting` rules
    ///   (and polls are scheduled mid-cast only when some rule is
    ///   `while_casting`). In the GCD lock, any rule the lock does not
    ///   hold back: off-GCD actions, exactly as at an event-driven
    ///   decision in the lock.
    /// - **Horizon.** Like every event, a poll at or past `duration`
    ///   starts nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<f64>,
    /// The action-queue window, in seconds: at a rotation decision, a rule
    /// whose `when` holds and whose ONLY blockers are its action's
    /// cooldown and its cost's regeneration, both ready within
    /// `queue_window` seconds, is QUEUED — the scan stops there, no
    /// lower-ranked rule is cast, and the decision re-runs when it is
    /// ready. This is how SimulationCraft waits for a higher-priority
    /// spell coming off cooldown instead of starting a lower one (its
    /// logs: a Fire Blast 0.24s from ready holds the Fireball behind it;
    /// one 0.26s away does not).
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = no queueing: a blocked rule is skipped and the
    /// next one is tried, the pre-queue behavior, byte-identical for every
    /// config that does not name it.
    ///
    /// # Evaluation instant
    ///
    /// A plain finite number `> 0`, read at compile time (anything else
    /// fails closed there). Applied at every rotation decision outside a
    /// cast: the rule's ready time is `max(cooldown ready, cost payable)`
    /// as of that decision, and the rule is queued when
    /// `now < ready <= now + queue_window`. Queueing schedules a wake at
    /// the ready time (or the GCD's end, if later) and draws no RNG.
    ///
    /// # Interactions
    ///
    /// - **Rule order.** Only rules ABOVE the first one eligible now can
    ///   queue: an eligible rule earlier in the scan is cast as before.
    /// - **GCD.** The lock alone never queues: a GCD-bound rule held only
    ///   by the lock is skipped as before, so an off-GCD rule below it can
    ///   still fire in the lock.
    /// - **Never payable** (a cost with no regeneration to reach it):
    ///   never queued.
    /// - **Re-checked, not committed.** Every decision while waiting (an
    ///   event's, a [`SimDefaults::poll`]'s, the wake's) scans afresh, so
    ///   the queued rule fires as soon as it is ready — earlier than the
    ///   predicted time if a gain arrives first — and a rule whose `when`
    ///   turned false meanwhile is dropped.
    /// - **Mid-cast scans** ([`crate::simdef::Rule::while_casting`]) never
    ///   queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_window: Option<f64>,
    /// Whether [`SimDefaults::queue_window`] holds the list for a rule
    /// whose COST is not payable yet. `true`: only for one whose cost is
    /// payable now and whose cooldown alone is short; a rule short of a
    /// resource is skipped, so a lower one is cast while it fills. This is
    /// SimulationCraft's actor: with a 35-energy bleed wanted at 32-34
    /// energy, a tenth of a second away, it casts the free filler below.
    ///
    /// # Default
    ///
    /// `false`: a cost regenerating within the window queues as a
    /// cooldown does, the behavior before this field, byte-identical.
    ///
    /// # Evaluation instant
    ///
    /// Read at compile time. The cost is tested at the rotation decision,
    /// with the rule's other gates: a cost payable only when the cooldown
    /// ends does not queue either.
    ///
    /// # Interactions
    ///
    /// - Without [`SimDefaults::queue_window`] there is nothing to
    ///   narrow: a compile error.
    /// - The skipped rule is still waited for if nothing below it is
    ///   cast: its wake (or [`SimDefaults::idle_wait`]'s check) is armed
    ///   as without the window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_window_payable_only: bool,
    /// The player's reaction time to a buff GAIN, which the rule symbol
    /// `react.<buff>` sees through: the buff's stack count as a player
    /// perceives it, a sampled delay after each gain, where
    /// `stacks.<buff>` sees the gain at once. SimulationCraft's
    /// `buff.X.react`. See [`ReactionDef`] for the sampling, the
    /// gain/restart/loss rules and the wake.
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = no reaction model: a rule reading
    /// `react.<buff>` is a compile error, and nothing changes for any
    /// config that does not name it (no slot, no event, no RNG draw).
    ///
    /// # Evaluation instant
    ///
    /// Validated at compile time; one delay is drawn per stack GAIN of a
    /// buff some `react.<buff>` reads, at the gain's instant.
    ///
    /// # Interactions
    ///
    /// - **Unread buffs** draw nothing: only buffs a `react.<buff>`
    ///   symbol names are tracked, so this block alone changes no
    ///   result.
    /// - **[`SimDefaults::queue_window`], [`SimDefaults::poll`], the
    ///   GCD**: a reaction's end is one more decision instant, like a
    ///   wake; it starts whatever a decision may start then (an off-GCD
    ///   rule in the lock, a [`Rule::while_casting`] rule mid-cast).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<ReactionDef>,
    /// Decide once per INSTANT: when several queue events share a
    /// time, the rotation decides after the last of them has resolved,
    /// not after each. Without it a decision between two coincident
    /// events (two projectiles landing together, two buffs expiring
    /// together) sees the instant half-resolved: a state no actor could
    /// observe, where SimulationCraft resolves both before its next
    /// action.
    ///
    /// # Default
    ///
    /// `false`: every event re-runs the decision, the pre-`settle`
    /// behavior, byte-identical for every config that does not set it.
    ///
    /// # Evaluation instant
    ///
    /// A plain bool, read at compile time. At run time, after each
    /// event the next queued one is peeked: if it is at the same time
    /// (and within the horizon) the decision is deferred to it; a
    /// deferred decision is never dropped, only moved to the instant's
    /// last event. Events a decision itself schedules at the current
    /// instant (a zero-delay effect) are resolved, and decided after,
    /// in turn.
    ///
    /// # Interactions
    ///
    /// - A stale reaction wake, which decides nothing alone, still
    ///   decides when an earlier event of its instant asked to.
    /// - The horizon instant decides nothing either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settle: bool,
    /// Check a channel's player cancel ([`Rule::interrupt`],
    /// [`Rule::interrupt_if`]) BEFORE each non-last segment lands rather
    /// than after it: the gate and the higher rules' eligibility read
    /// the state that segment lands INTO, not the state it leaves. A
    /// check that holds lets the segment land in full (damage, gain,
    /// effects, procs), then ends the cast there, and the rotation
    /// decides afresh — the rule that decided the cut need not be the
    /// one cast. SimulationCraft decides a channel's interrupt at a
    /// tick before that tick's impact.
    ///
    /// # Default
    ///
    /// `false`: the check runs after a non-last segment's landing (its
    /// procs included) and a cut casts the higher rule that decided it
    /// at once, the pre-existing behavior, byte-identical for every
    /// config that does not set it.
    ///
    /// # Evaluation instant
    ///
    /// A plain bool, read at compile time. At run time the check runs
    /// at the landing instant, before that landing's transaction; the
    /// cut itself follows the landing. A segment's `segments_done`
    /// reads one lower than under the default (the landing has not
    /// counted yet). The last segment is never checked under either
    /// setting.
    ///
    /// # Interactions
    ///
    /// - **Instant segments** landing synchronously after a timed one
    ///   are each checked before their own landing, as under the
    ///   default each is checked after.
    /// - **[`SimDefaults::settle`]**: the fresh decision after a cut is
    ///   the run loop's ordinary one, so `settle` defers it to the last
    ///   event of the instant like any other.
    /// - The cast's `cancelled` count and the `CastCancelled` trace event
    ///   are as under the default; the event's `replacement` names the
    ///   rule that decided the cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupt_before_landing: bool,
    /// Decide a channel's chain ([`Rule::chain`], [`Rule::chain_if`])
    /// BEFORE each non-last segment lands rather than after it: the
    /// `chain_if` and the rotation scan read the state that segment
    /// lands INTO, not the state it leaves (a stack the landing itself
    /// gains cannot stop the chain). A chain so decided lets the segment
    /// land in full (damage, gain, effects, procs), then cuts the cast
    /// and begins the chosen one at that instant, carrying the segments
    /// still unlanded. SimulationCraft's `chain=1` recasts inside the
    /// tick event, before that tick's impact.
    ///
    /// # Default
    ///
    /// `false`: the chain is decided after the landing's whole
    /// transaction.
    ///
    /// # Evaluation instant
    ///
    /// A plain bool, read at compile time. At run time the decision is
    /// made at the landing instant, before that landing's transaction;
    /// `segments_done` reads one lower, and `segments_remain` one
    /// higher, than under the default.
    ///
    /// # Interactions
    ///
    /// - **[`SimDefaults::interrupt_before_landing`]** is independent:
    ///   when both are set and both hold at one landing, the cancel
    ///   wins, as it does when only it runs before.
    /// - A landing whose own effects interrupt the cast leaves nothing
    ///   to chain.
    /// - The recast pays its cost after the landing: if the landing left
    ///   the chosen action unpayable, the chain does not happen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chain_before_landing: bool,
    /// A pause after every CHANNEL — a segmented cast
    /// ([`ActionDef::segments`]) that lands its last segment — before the
    /// rotation may start anything: the time a player takes to notice the
    /// channel ended. Written `"channel_lag": { "mean": 0.25, "stddev":
    /// 0.06 }`; see [`ChannelLagDef`].
    ///
    /// # Default
    ///
    /// Absent: a channel's last landing frees the actor at once, the
    /// pre-`channel_lag` behavior, byte-identical (nothing is drawn).
    ///
    /// # Evaluation instant
    ///
    /// The lag is drawn at the last landing, after that landing's whole
    /// transaction (its effects and proc rolls): `max(0, Normal(mean,
    /// stddev))` from a stream no other draw shares in
    /// [`crate::sim::Mode::MonteCarlo`]; exactly `mean` in
    /// [`crate::sim::Mode::Expected`]. Until `landing + lag` no rule may
    /// start — on or off the GCD — and the rotation is re-decided at its
    /// end (a wake of the rest class).
    ///
    /// # Interactions
    ///
    /// - Holds rules the way a cooldown does: a [`SimDefaults::queue_window`]
    ///   rule queues for it like for any cooldown.
    /// - A CANCELLED channel (a [`Rule::interrupt`]) and an unsegmented
    ///   cast pause nothing; a channel's own free casts (instant) neither.
    /// - The GCD runs on through the lag (it started at the cast start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_lag: Option<ChannelLagDef>,
    /// How a FREE actor waits after a rotation decision that started
    /// nothing: SimulationCraft's idle behaviour (black box, Subtlety
    /// Rogue), where the list is not re-read at every later event.
    /// Written `"idle_wait": { "poll": 0.1, "lag_mean": 0.095,
    /// "lag_stddev": 0.01 }`; see [`IdleWaitDef`] for the rules.
    ///
    /// # Default
    ///
    /// Absent: every event re-runs the decision and a cost wake fires at
    /// the exact instant the cost is payable, the pre-`idle_wait`
    /// behavior, byte-identical (no event, no draw).
    ///
    /// # Evaluation instant
    ///
    /// Validated at compile time. At run time a wait starts at the end
    /// of a rotation decision (outside a cast) that started nothing
    /// while the actor is free: not mid-cast, the GCD lock released and
    /// any [`SimDefaults::channel_lag`] over. The wait ends at the first
    /// decision that begins a cast. One lag is drawn per cost-gated wait
    /// as it starts (and per [`IdleWaitDef::nudges`] nudge that arms a
    /// check), from a stream no other draw shares
    /// ([`crate::sim::Mode::MonteCarlo`]); exactly `lag_mean` in
    /// [`crate::sim::Mode::Expected`]. Polls draw nothing.
    ///
    /// # Interactions
    ///
    /// - **The GCD lock / a channel's lag** are not idle: a decision
    ///   inside them keeps its exact wakes up to the lock's end (an
    ///   off-GCD rule's, the GCD wake itself), and a wake that would
    ///   land after the end is left to the decision at the end.
    /// - **Cooldowns** (an action's, a [`Rule::line_cd`]): a wait whose
    ///   rule is held by a cooldown, its cost payable by then, keeps the
    ///   exact cooldown wake — no lag, off the poll grid.
    /// - **[`SimDefaults::poll`]** polls only a BUSY actor; this block's
    ///   `poll` only an idle one. A busy poll landing in an idle wait is
    ///   one more event: it starts nothing.
    /// - **[`SimDefaults::queue_window`]** still stops the scan at a
    ///   queued rule; its wait is cost- or cooldown-gated as above. With
    ///   [`SimDefaults::queue_window_payable_only`] a rule short of its
    ///   cost stops nothing, so a check can cast one below it.
    /// - **Reactions** ([`SimDefaults::reaction`]): a reaction ending
    ///   in a wait starts nothing; the wait's next check sees it.
    /// - **[`SimDefaults::settle`]**: a check deferred to the last event
    ///   of its instant stays a check.
    /// - **Horizon**: a check at or after `duration` starts nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_wait: Option<IdleWaitDef>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this block.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SimDefaults {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "measure",
        "event_order",
        "proc_rolls",
        "gcd",
        "poll",
        "queue_window",
        "queue_window_payable_only",
        "reaction",
        "settle",
        "interrupt_before_landing",
        "chain_before_landing",
        "channel_lag",
        "idle_wait",
    ];

    /// `true` when serializing this block would write nothing a reader
    /// needs: every knob at its default AND no `_` annotations to carry
    /// (`default()` has an empty `extra`, so equality covers both). Used
    /// by [`SimDef`]'s `skip_serializing_if`, so a config that never
    /// wrote a `defaults` block round-trips without one — while a block
    /// holding only annotations still survives (annotations are the one
    /// content `extra` is FOR). Spelled as whole-struct equality, not a
    /// per-field predicate, so a knob added by a later task cannot be
    /// silently DROPPED on serialize by an un-extended list (P8d's
    /// `event_order` and P8e's `proc_rolls` each landed under exactly
    /// this cover).
    #[must_use]
    pub fn is_vacuous(&self) -> bool {
        *self == Self::default()
    }
}

/// [`SimDefaults::reaction`]: the reaction time between a buff's stack
/// GAIN and the rotation acting on it, read through the rule symbol
/// `react.<buff>`. Written `"reaction": { "mean": 0.42, "stddev": 0.06,
/// "tail": 0.1 }`.
///
/// # The delay
///
/// Each gain draws one delay, an ex-Gaussian:
///
/// ```text
/// delay = max(0, Normal(mean, stddev)) + Exponential(mean = tail)
/// ```
///
/// `stddev: 0` makes the normal part exactly `mean`; `tail: 0` drops the
/// exponential part. [`crate::sim::Mode::MonteCarlo`] samples it from a
/// per-buff RNG stream that no other draw shares (so the main stream,
/// and every other buff's, is untouched). [`crate::sim::Mode::Expected`]
/// draws nothing and uses `mean + tail` exactly — the configured
/// location, not the clamp-corrected expectation, which differs only
/// when `stddev` is a sizable fraction of `mean` (EV's general rule:
/// a sampled quantity becomes a fixed one, never a blend of timelines).
///
/// # What `react.<buff>` reads
///
/// The buff's PERCEIVED stack count: its live count once no reaction is
/// pending (`now >= react_at`), else `min(seen, live count)`, where
/// `seen` is the count the player last perceived. Per tracked buff:
///
/// - **A gain** (the count rises — a first application or an added
///   stack): with no reaction pending, `seen` becomes the count just
///   before the gain and `react_at = now + delay`. With one already
///   pending, the reaction RESTARTS (`react_at = now + delay`, a fresh
///   draw) and `seen` stays the earlier perceived count, lowered to the
///   count just before this gain if a loss took it lower meanwhile — a
///   player who has not yet reacted to the first gain does not react
///   faster because a second one arrived.
/// - **A loss** (stacks removed or expired) is seen at once: the `min`
///   caps the perceived count at the live one, and a reaction pending
///   across the loss can never reveal stacks that are gone.
/// - **A refresh** that leaves the count unchanged is not a gain: it
///   neither starts nor restarts a reaction (a [`ProcDef::seen`] one
///   ends a pending one, below).
///
/// # The wake
///
/// The rotation is re-decided at exactly `react_at` (one queue event of
/// the rest class, see [`EventOrder`]; a restart makes the earlier one
/// stale, and a stale one triggers no decision), so a rule gated on
/// `react.<buff>` fires the moment the reaction ends — while idle, in
/// the GCD lock (an off-GCD rule), or mid-cast (a
/// [`Rule::while_casting`] rule). A reaction ending at or after the
/// horizon starts nothing, like any event there.
///
/// # Gains seen at once (`ProcDef::seen`)
///
/// A proc's [`ProcDef::seen`] expression, when it holds at a firing,
/// makes every stack gain that firing's own `apply_buff` effects make
/// perceived at once: no delay is drawn (Monte Carlo consumes nothing
/// from the buff's reaction stream, so its later delays are the ones it
/// would have drawn without this gain), no wake is scheduled, and a
/// reaction already pending ENDS — the player now sees the live count,
/// even when the application gained nothing (a buff at its cap).
/// Same rule in both modes. Every other gain keeps the delay, notably a
/// buff an ACTION's own [`ActionDef::effects`] apply (a proc's
/// `cast_action` free cast included).
///
/// # Where `react.<buff>` is legal
///
/// Only in a rotation rule's `when` and `interrupt_if`: every other sim
/// expression fails closed at compile time naming the field. Reading it
/// with no `reaction` block, or for an `ev_uptime: expected` buff, also
/// fails closed; an unknown buff is the same error as `stacks.<buff>`'s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReactionDef {
    /// The normal part's mean, in seconds. Required; finite and `>= 0`.
    pub mean: f64,
    /// The normal part's standard deviation, in seconds. Default `0` (the
    /// normal part is exactly `mean`); finite and `>= 0`.
    #[serde(default)]
    pub stddev: f64,
    /// The exponential part's mean, in seconds. Default `0` (no
    /// exponential part); finite and `>= 0`. All three `0` — a delay
    /// that is identically zero, which is just `stacks.<buff>` — fails
    /// closed.
    #[serde(default)]
    pub tail: f64,
    /// How a stack gained while an earlier gain's reaction is still
    /// pending is perceived. Default [`ReactGains::Restart`] (the rule
    /// above: the reaction restarts); [`ReactGains::Each`] gives every
    /// gained stack its own delay instead.
    #[serde(default)]
    pub gains: ReactGains,
    /// Unknown keys, collected for the fail-closed walk (see [`SimDef`]'s
    /// "Unknown keys").
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ReactionDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &["mean", "stddev", "tail", "gains"];
}

/// [`SimDefaults::channel_lag`]: the pause after a channel, `max(0,
/// Normal(mean, stddev))` seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelLagDef {
    /// The mean, in seconds. Required; finite and `>= 0`.
    pub mean: f64,
    /// The standard deviation, in seconds. Default `0` (exactly `mean`);
    /// finite and `>= 0`. Both `0` fails closed (no lag at all: leave the
    /// block out).
    #[serde(default)]
    pub stddev: f64,
    /// Unknown keys, collected for the fail-closed walk (see [`SimDef`]'s
    /// "Unknown keys").
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ChannelLagDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &["mean", "stddev"];
}

/// [`SimDefaults::idle_wait`]: how a free actor whose rotation decision
/// started nothing waits for its next one. Written `"idle_wait": {
/// "poll": 0.1, "lag_mean": 0.095, "lag_stddev": 0.01 }`.
///
/// # The wait
///
/// At the decision that starts the wait, every rule whose `when` holds
/// and whose cost is payable some time (now, or by regeneration) is a
/// candidate, ready at `max(cooldown ready, cost payable)`:
///
/// 1. **Cost-gated** — some candidate's cost is payable only after its
///    cooldown (and GCD, lag and `line_cd`) is ready, and the resource
///    short last is one of [`IdleWaitDef::resources`]: the actor re-checks
///    `lag` seconds after the EARLIEST such candidate's cost is payable,
///    `lag = max(0, Normal(lag_mean, lag_stddev))`, drawn once for the
///    wait. Until then a resource gain (a swing's, a periodic tick's)
///    starts nothing; it re-arms the check to `lag` after the instant
///    the candidate's cost is now payable — the gain's own instant if
///    it covered the cost — when that is earlier than the armed check.
///    No polling.
/// 2. **Otherwise** (every rule held by its `when`, or never payable —
///    a resource with no regeneration that only an event can grant):
///    the actor re-checks every `poll` seconds on a grid from the wait's
///    start (`start + k·poll`, never summed poll by poll), each poll
///    landing 1 ns after its nominal instant so an event at the same
///    instant up to floating-point rounding resolves before it.
/// 3. **Cooldown-gated** candidates (cost payable by the time the
///    cooldown is ready — a resource not in
///    [`IdleWaitDef::resources`] counting as a cooldown) keep their
///    exact wake at the cooldown's ready instant, alongside either of
///    the above; an event that brings one sooner (a cooldown reduction,
///    a gain of such a resource) moves that wake, to its own instant if
///    the rule is ready then.
/// 4. **Nothing else** (but [`IdleWaitDef::nudges`], when given, which
///    bring a cost-gated wait's check forward) starts a rotation cast
///    while the actor waits: only the wait's own checks and cooldown wakes run the decision —
///    never a wake armed for an earlier wait, or while the actor was
///    busy. Any other event is resolved (damage, procs, gains, buffs)
///    without one; one that changes the waited-for rule's state moves
///    its check as above (the rule's `when` read first: if it no longer
///    holds, nothing moves), and one that leaves a cooldown or unlisted
///    resource the last blocker turns the wait exact.
///
/// A check that starts nothing starts a fresh wait from its instant (a
/// fresh lag), except that a polling wait that stays a polling wait
/// keeps its grid: its own poll arms the next grid point, and a
/// cooldown's wake between two polls leaves the pending one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdleWaitDef {
    /// The poll interval of a wait that is not cost-gated, in seconds.
    /// Required; finite and `> 0`.
    pub poll: f64,
    /// The mean of a cost-gated wait's lag, in seconds. Required; finite
    /// and `>= 0`.
    pub lag_mean: f64,
    /// The lag's standard deviation, in seconds. Default `0` (exactly
    /// `lag_mean`); finite and `>= 0`.
    #[serde(default)]
    pub lag_stddev: f64,
    /// The resources whose regeneration a cost-gated wait waits for.
    /// Absent (the default): every resource. Present: a cost short only
    /// of a resource NOT listed is waited for like a cooldown — an exact
    /// wake when it is payable, no lag — which is how a config that
    /// models a cooldown or charges as a regenerating resource keeps
    /// them exact. Each name must be a declared resource (fail closed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Vec<String>>,
    /// What else makes a cost-gated wait re-check: see [`IdleNudges`].
    ///
    /// # Default
    ///
    /// Absent: only the waited-for cost does, byte-identical to a config
    /// without the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudges: Option<IdleNudges>,
    /// Unknown keys, collected for the fail-closed walk (see [`SimDef`]'s
    /// "Unknown keys").
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// [`IdleWaitDef::nudges`]: what tells a cost-gated wait to look again
/// before its cost is payable. Written `"nudges": { "thresholds": {
/// "energy": [30, 40] }, "ticks": ["rip"], "buffs": ["clearcasting"] }`.
/// SimulationCraft's actors are made ready a lag after any of these, not
/// only when the spell they want is payable: a proc that makes another
/// spell free is acted on within a lag, and a condition that has come
/// true meanwhile is seen.
///
/// # The rule
///
/// A nudge at time `t` arms a check at `t + lag` (a fresh
/// [`IdleWaitDef`] lag), unless a check is already on its way, that is
/// the waited-for cost has come payable or an earlier nudge has landed
/// since the last decision. The check is a decision like any other: it
/// casts, or starts a fresh wait.
///
/// # Default
///
/// Each list is empty when absent; all empty is the same as no block.
///
/// # Evaluation instants
///
/// - A threshold's crossing is predicted when the wait starts, from the
///   amount and regeneration then: the first listed amount above it.
///   Later changes of either move nothing (a listed buff's change nudges
///   anyway, and the waited-for cost keeps its own re-arming).
/// - A tick or a buff change nudges at its own instant, after every
///   effect of the event that caused it (with `settle`, of the instant).
///
/// # Interactions
///
/// - Only a cost-gated wait listens. A polling wait already re-checks
///   every [`IdleWaitDef::poll`], a busy actor decides when it is free,
///   and a cooldown's exact wake is unchanged.
/// - The lags come from the wait's own stream ([`IdleWaitDef`]), so no
///   other roll moves.
/// - Fails closed at `sim::compile`, naming the entry: an unknown
///   resource or buff, a threshold that is not finite and `> 0`, a
///   resource not in [`IdleWaitDef::resources`] when that list is
///   present, and a `ticks` buff with neither a
///   [`BuffDef::periodic`] nor a [`BuffDef::bank`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdleNudges {
    /// Per resource, the amounts whose crossing by regeneration nudges
    /// (the costs of the rotation's actions).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub thresholds: BTreeMap<String, Vec<f64>>,
    /// Buffs whose every tick nudges, a partial last one included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ticks: Vec<String>,
    /// Buffs that nudge when applied (a refresh and a stack included)
    /// and when they end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buffs: Vec<String>,
}

impl IdleWaitDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] =
        &["poll", "lag_mean", "lag_stddev", "resources", "nudges"];
}

/// [`ReactionDef::gains`]: how `react.<buff>` perceives a stack gained
/// while an earlier gain's reaction is still pending. Written
/// `"gains": "restart"` (the default) or `"gains": "each"`.
///
/// - **`restart`** (default): the rule in [`ReactionDef`] — the pending
///   reaction restarts with a fresh draw and none of the gains is seen
///   until it ends, so a steady stream of gains (each sooner than the
///   delay after the last) keeps every one of them hidden.
/// - **`each`**: every gained stack draws its OWN delay and is perceived
///   that long after its own gain, whatever else is pending — the
///   perceived count is `min(live count, seen + gains whose delay has
///   ended)`. A gain of `n` stacks at once draws `n` delays, in stack
///   order, from the buff's stream. Each pending gain's end is a wake
///   (the rest class, like `restart`'s one). A loss is seen at once:
///   the perceived count is capped by the live one, and at the buff's
///   next gain the pending stacks a loss took are dropped (the
///   latest-ending first) and `seen` falls to the count before that
///   gain if a loss took it lower. A [`ProcDef::seen`] gain perceives
///   the live count at once and drops every pending gain, as under
///   `restart`. Expected-value mode draws nothing: every delay is
///   `mean + tail`.
///
/// The two agree whenever a buff never gains while a reaction is
/// pending (a one-stack proc buff the rotation spends before it can
/// proc again).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReactGains {
    /// A gain while a reaction is pending restarts it.
    #[default]
    Restart,
    /// Every gained stack is perceived its own delay after its gain.
    Each,
}

/// The instant ONE cast's world is measured at — the moment the
/// executor captures the cast's world snapshot (its effective build and
/// effective phase, taken together), which every `Plan` evaluation in
/// that cast's completion transaction then reads: the damage overlay
/// ([`ActionDamage::stats`], whose [`NumOrExpr`] values evaluate AT the
/// measured instant), `hits_per_use`, the crit chance / EV `on_crit`
/// weight, and the tick capture of every `ApplyBuff` entry in the
/// action's [`ActionDef::effects`] list (build AND phase — one world per
/// cast, P8c).
///
/// Configured package-wide via [`SimDefaults::measure`] and overridden
/// per action via [`ActionDef::measure`]. **Default:
/// [`Measure::CastComplete`]** — the 0.3.0 instant, byte-identical for
/// every config that names neither field.
///
/// # Interactions worth knowing before switching
///
/// - **`casts.<self>`** in a `damage.stats` expression: under
///   `cast_complete` it INCLUDES the completing cast (counts from `1` on
///   the first cast — the P7b rule); under `cast_start` the in-flight
///   cast has not been counted yet, so it does NOT (counts from `0`).
///   The same shift applies to every sim-state read in the overlay: a
///   resource reads its cast-start amount (post-cost, pre-`gain`), not
///   its post-`gain` one.
/// - **Sim-FIELD expressions are NOT governed by this knob.**
///   `duration`, `cost`, `gain` and `cooldown` keep their own documented
///   instants ([`NumOrExpr`]'s table) and their live sequential
///   sim-state reads — "one world" governs `Plan` evaluations, never
///   sim-state reads. A pandemic-style `duration` still reads the live
///   `buff_remaining.<self>` at application.
/// - **A proc-fired free cast is measured at ITS OWN instant, live** —
///   it is never frozen to the triggering cast's snapshot, whatever
///   either action's `measure` says (a free cast begins and completes at
///   the firing proc's instant, so the two measures coincide there).
/// - **Measurement is not ATTRIBUTION.** A `cast_start` cast that spans
///   a phase boundary is PRICED against the start instant's world (the
///   snapshot's phase) but its damage is CREDITED to the phase it
///   completes in — the completion instant's row of the per-phase
///   report, where damage has always landed. This knob moves what a
///   cast is worth, never which phase's ledger the worth is written
///   into. (Which phase a COINCIDENT boundary-instant cast lands in is
///   [`EventOrder`]'s question — its zero-weight-phase flip moves both
///   measurement and attribution together, because it reorders the
///   events themselves.)
/// - **Segments** ([`ActionDef::segments`]): the instant is read PER
///   SEGMENT, resolved `segment.measure ?? action.measure ??
///   defaults.measure`. `cast_complete` measures at THAT segment's
///   landing (post-`casts` increment, post-`segments_done` increment);
///   `cast_start` at THAT segment's start — the previous landing's
///   instant (cast start for segment 0), after the previous landing's
///   effects and proc rolls, so a buff the previous segment applied is
///   in its world. An instant segment (`duration` `0`) follows the
///   instant-cast rule below.
/// - **Instant casts** (`cast_time` `0`): an instant cast is ALWAYS
///   measured at the completion position, whatever `measure` says. Cast
///   start and cast complete share the wall-clock instant, but the
///   intra-instant positions differ — the completion capture runs
///   post-`gain`, post-`casts` increment — so under `cast_start` a
///   zero-time cast's `casts.<self>` counts from 1 while an
///   epsilon-time cast's counts from 0. That discontinuity is the
///   documented behavior, not an accident, and it is pinned
///   (`an_instant_cast_is_measured_at_the_completion_position_even_under_cast_start`).
///
/// `#[non_exhaustive]` for [`EffectDef`]'s reason: a third measurement
/// instant (a projectile-impact delay, say) is plausible and would have
/// to land here, so an exhaustive `match` downstream would make that a
/// breaking change for no gain. (Contrast [`NumOrExpr`], deliberately
/// exhaustive: "number or expression" is a closed set by construction; a
/// measurement-instant vocabulary is not.) Variants stay freely
/// constructible; only an exhaustive `match` needs a wildcard arm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Measure {
    /// Measure in the completion transaction — after `gain` is credited
    /// and the cast is counted, before the action's effects and its proc
    /// rolls. The 0.3.0 instant, and the default.
    #[default]
    CastComplete,
    /// Measure when the cast BEGINS — after the cost is paid and the
    /// cooldown armed, i.e. against the world the cast leaves behind as
    /// it starts. The snapshot then rides the in-flight cast to its
    /// completion transaction, where every `Plan` evaluation reads it.
    CastStart,
}

/// The order COINCIDENT events resolve in — when two entries of the
/// executor's event queue share one instant, which one is processed
/// first (P8d).
///
/// Configured package-wide via [`SimDefaults::event_order`]. **Default:
/// [`EventOrder::Scheduled`]** — the long-standing behavior,
/// bit-identical for every config that does not name the field.
///
/// **SimDef-global ONLY — deliberately no per-entity override.**
/// Ordering is a property of the QUEUE, not of any one spell: a
/// collision involves TWO entities (this bolt's completion against that
/// buff's expiry), so a per-spell tie-break field is incoherent — when
/// the two entities disagree, neither one's field can claim the
/// collision.
///
/// # The two orders
///
/// - [`Scheduled`](EventOrder::Scheduled) is the honest name for the
///   0.3.0 behavior: coincident events resolve in SCHEDULING order —
///   first scheduled, first processed (the queue's `seq` tiebreaker).
///   "Expiry before completion" was never a designed rule, only
///   incidental: an expiry usually holds the lower `seq` because it was
///   scheduled back at the buff's APPLICATION, earlier than the
///   completion (scheduled at cast start).
/// - [`CompletionsFirst`](EventOrder::CompletionsFirst): every cast
///   completion outranks every coincident buff expiry, phase boundary,
///   rotation wake, decision poll, delayed free-cast landing
///   ([`EffectDef::DelayedCast`]) and swing ([`SimDef::swings`]). Within
///   a class, scheduling order still decides.
///
/// # Interactions worth knowing before switching
///
/// - **The cast-grid footgun** (`sim` module docs, "A buff expiring on
///   the cast grid") becomes fixable at the ORDERING level: a cast
///   completing exactly as its own buff lapses now resolves first,
///   measures WITH the still-live buff, and its reapplication makes the
///   pending expiry stale. This complements P8c's measurement-level fix
///   ([`Measure::CastStart`]): one knob moves the measurement off the
///   collision, the other moves the collision itself.
///   `examples/poe2_triggers.rs` runs both against the same on-grid
///   config and both restore the same number (1837.5 → 2175).
/// - **The zero-weight-final-phase flip:** a cast completing exactly at
///   a phase boundary resolves BEFORE the boundary under
///   `completions_first`, so it is measured under — and attributed to —
///   the OLD phase. The old attribution (boundary first, the cast lands
///   in the zero-width phase) was documented as an incidental
///   consequence of `seq` order; under this knob the flip is DESIGNED,
///   and pinned as such
///   (`a_zero_weight_final_phase_cast_flips_to_the_old_phase_under_completions_first`).
/// - **Horizon-drain semantics are UNCHANGED** (P7e-T2): every event
///   already scheduled at `t == duration` is still processed, whatever
///   the order. This knob decides which event at the horizon resolves
///   FIRST, never WHETHER one resolves.
/// - **Seeded Monte Carlo stays deterministic under every setting:**
///   `seq` breaks all residual ties, so a run's event order — and
///   therefore its RNG draw order — is a pure function of (config,
///   seed).
///
/// `#[non_exhaustive]` for [`Measure`]'s reason: a third policy is
/// plausible (an EXPLICIT expiries-first, say, or a full per-class rank
/// table) and would have to land here, so an exhaustive `match`
/// downstream would make that a breaking change for no gain. Variants
/// stay freely constructible; only an exhaustive `match` needs a
/// wildcard arm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventOrder {
    /// Coincident events resolve in scheduling (`seq`) order — first
    /// scheduled, first processed. The 0.3.0 behavior, and the default.
    #[default]
    Scheduled,
    /// Every `CastComplete` — and every segment landing of a segmented
    /// cast ([`ActionDef::segments`]), which ranks with it — outranks
    /// every coincident buff expiry, phase boundary, and rotation wake;
    /// within a class, scheduling order still decides.
    CompletionsFirst,
}

/// How a proc's chance is ROLLED against one damaging cast's hits (P8e).
///
/// Configured package-wide via [`SimDefaults::proc_rolls`] and overridden
/// per proc via [`ProcDef::rolls`] — the override lives on the PROC
/// because rolling is the proc's semantics; the hit count is already the
/// action's. **Default: [`ProcRolls::PerCast`]** — the long-standing
/// behavior, bit-identical (including Monte Carlo RNG draw order) for
/// every config that names neither field.
///
/// # The two policies
///
/// - [`PerCast`](ProcRolls::PerCast) (default): one roll per damaging
///   cast, `hits_per_use`-blind — a 5-hit cast presents the same single
///   qualifying roll a 1-hit cast does. For a SEGMENTED action
///   ([`ActionDef::segments`]) "per cast" reads per DAMAGING SEGMENT:
///   each damaging landing is one qualifying event, a wind-up segment
///   (no `damage`) presents none, and `per_hit` counts each segment's
///   own measured hits.
/// - [`PerHit`](ProcRolls::PerHit): one roll per HIT, where the hit
///   count is the cast's measured `hits_per_use` (from the cast's world
///   snapshot — the [`Measure`] instant, the same value its damage is
///   multiplied by). In `Mode::Expected` the EV accumulator is fed once
///   per hit (`acc += chance × weight` per hit — under the default
///   `per_cast` [`ActionDef::crit_rolls`], the `on_crit` crit-probability
///   weight applies per hit) and multiple crossings can
///   fire within one cast; in `Mode::MonteCarlo` each hit is its own
///   Bernoulli draw. The two modes' long-run fire rates agree under
///   either policy: under the default `per_cast` crit sampling, EV's
///   per-hit weight times the hit count is exactly the expectation of
///   MC's per-hit draws under the cast's one sampled crit mask (see
///   "on_crit" below).
///   (That one-mask-per-cast statement holds under a resolved
///   [`ActionDef::crit_rolls`] of `per_cast`; under `per_hit` each hit
///   samples its own crit — see that field.)
///
/// # Scope: which rolls this governs
///
/// The knob governs the HIT-driven triggers ([`Trigger::OnHit`],
/// [`Trigger::OnCrit`], [`Trigger::OnNonCrit`]) — the ones whose event
/// today approximates "the cast's hits" as a single roll. An
/// [`Trigger::OnCast`] (or [`Trigger::OnStart`]) proc's event is the
/// CAST itself, so it rolls once per cast (at its first landing, or its
/// start) under either setting, whatever
/// `rolls` says (the [`Measure`]-on-instant-casts precedent: documented behavior, not an
/// error — a utility cast has no hits at all, so there is nothing for
/// `per_hit` to count there). Unchanged rules: a utility cast (no damage)
/// presents no `on_hit`/`on_crit`/`on_non_crit` roll under either policy,
/// and a proc-triggered FREE cast rolls no procs at all (P7d), so its hits
/// are never counted by anyone.
///
/// # The ICD-at-one-instant rule
///
/// All hits of one cast land at the SAME instant in the current model,
/// so any `icd > 0` caps fires at ONE per cast even under `per_hit`: the
/// first fire arms `icd_ready_at = now + icd > now`, and every remaining
/// hit of that cast is then ICD-gated — skipped outright, its mass
/// discarded (the P6 review/I1 hard-gate rule, applied per hit; EV
/// banking what MC's gate discards is exactly the over-fire that rule
/// exists to prevent). `icd: 0` permits multiple fires per cast.
///
/// # Chance is evaluated once per proc per cast
///
/// A cast's hits are simultaneous and land in one measured world, so the
/// `chance` expression is evaluated ONCE per proc per cast and that one
/// value feeds every hit's roll — a fire mid-cast (its buff, its free
/// cast) is never visible to its own sibling hits' chance, exactly as a
/// hit cannot retroactively change the world it landed in (P8c). It IS
/// visible to every LATER proc in the same trigger batch (the P7b
/// per-proc slot refresh, unchanged) and to every later cast. Note the
/// evaluation is LIVE at the roll instant — the once-per-cast rule is
/// about the COUNT of evaluations, not their world: `chance` reads the
/// current sim state when the proc batch runs (the completion), never
/// the cast's [`Measure`] snapshot, which feeds only `Plan` evaluations
/// (damage, `hits_per_use`, crit weight, tick captures).
///
/// # Fail-closed
///
/// `per_hit` rolls a literal count, so the measured `hits_per_use` must
/// be a whole number `>= 0` at the roll instant — a fractional value is
/// an EV averaging device with no per-hit reading, and the contradiction
/// is a positioned run error naming the proc, the action, and the value
/// (under `per_cast` the roll is hits-blind and any finite value stays
/// legal). The count is also CAPPED (at 10,000 rolls per cast — the
/// executor's `PER_HIT_ROLL_LIMIT`): real multi-hit skills measure
/// under a hundred hits, and one config line must not hang the run
/// loop; above the cap the same positioned error names the limit.
///
/// `#[non_exhaustive]` for [`Measure`]'s reason (the
/// [`Measure`]/[`EventOrder`]/[`EffectDef`] precedent chain): a third
/// policy (a per-projectile-chain roll, a capped per-hit variant) is
/// plausible and would have to land here, so an exhaustive `match`
/// downstream would make that a breaking change for no gain. Variants
/// stay freely constructible; only an exhaustive `match` needs a
/// wildcard arm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProcRolls {
    /// One roll per damaging cast, `hits_per_use`-blind. The
    /// long-standing behavior, and the default.
    #[default]
    PerCast,
    /// One roll per measured hit — EV feeds the accumulator per hit, MC
    /// draws per hit; the ICD gates between fires (see the
    /// ICD-at-one-instant rule on the type docs).
    PerHit,
}

/// A literal number or an expression string, evaluated at a documented
/// instant.
///
/// Untagged: a JSON number deserializes to [`NumOrExpr::Num`] and a JSON
/// string to [`NumOrExpr::Expr`]. Every rtce 0.2.0 config — which only
/// ever wrote plain numbers in these positions — therefore PARSES
/// unchanged, and a literal reaches the executor as the identical `f64`
/// the old field held: `Num` is pre-baked into a constant at
/// `sim::compile`, so the literal path adds no evaluation and no rounding.
/// (That is a statement about THIS type only. The 0.3.0 release notes
/// carry two deliberate executor behavior FIXES landed alongside it, which
/// can move results for configs whose proc `chance` reads state another
/// proc mutates in the same trigger batch, or which have an `on_hit` proc
/// that changes crit chance — see the CHANGELOG.)
///
/// An `Expr` is parsed at `sim::compile` against the sim symbol space (see
/// the `sim` module docs), with the usual positioned, fail-closed error
/// for an unknown identifier or a syntax problem. Pipeline stages and
/// buckets are NOT in that space — naming one is a compile error, the same
/// as any other unresolved name.
///
/// # Evaluation instants
///
/// An expression is re-evaluated every time its field is USED, at the
/// instant named below — never once up front:
///
/// | Field | Evaluated |
/// |---|---|
/// | [`BuffDef::duration`] | at application (snapshotted onto that window) |
/// | [`ActionDef::cooldown`] | at cast start |
/// | [`ActionDef::cost`] values | at cast start — and at every decision that merely CHECKS affordability |
/// | [`ActionDef::gain`] and [`ActionDef::gain_random`] values | at cast complete (the last landing of a segmented action) |
/// | [`SegmentDef::duration`] | at the segment's start (the previous landing, or cast start for segment 0) |
/// | [`ActionDamage::stats`] values | at the action's MEASURED instant — cast complete by default, cast start under [`Measure::CastStart`] |
///
/// A cost expression is therefore RE-CHECKED at each decision point, never
/// PREDICTED: the executor's resource-affordability wake time is solved
/// from the cost as evaluated at that decision instant, and if the
/// expression's value has changed by the time the wake fires, the wake
/// simply re-decides at the new value (see `sim::exec`'s `afford`).
///
/// Keep cost expressions CHEAP for that reason. A cost is the only one of
/// these fields evaluated on a hot path — once per rule per decision point
/// — where the others are evaluated once per cast or per buff
/// application. A literal costs nothing at all (it is a pre-baked
/// constant), so leave a fixed cost as a number.
///
/// # Objective reads
///
/// `objective.<name>` (a `Plan` objective's deterministic, branch-weighted
/// EXPECTED value; never sampled, no RNG, in both modes) is legal in
/// exactly the fields in the instants table above except `damage.stats` (circular), plus action
/// `cast_time` (evaluated at cast start, after payment), proc `chance` and
/// rotation rule `when`; it is a compile error in `damage.stats` (all of
/// it, `hits_per_use` included) and in resource `max`/`regen_per_sec`. DEFAULT: absent,
/// and a config reading none is unchanged. It is evaluated at the reading
/// field's instant (the table's column), against that field's world:
///
/// | Field | World |
/// |---|---|
/// | [`ActionDef::cast_time`], [`ActionDef::cooldown`], [`ActionDef::cost`], [`ActionDef::gain`], [`SegmentDef::duration`] | the effective build WITH the action's (segment's) `damage.stats` overlay, built at THAT field's instant (`gain`, `cost`, `cooldown`, `cast_time` here mean an UNSEGMENTED damaging action; a segmented action's are action-level, see the next row) |
/// | the same fields on a utility action (no `damage`), and ALL of a segmented action's action-level fields (`cooldown`, `cost`, `gain`) | the plain effective build |
/// | [`BuffDef::duration`], proc `chance`, rule `when` | the plain effective build |
///
/// The overlay is built at the field's instant, NOT at the measure
/// instant: `gain`'s overlay (cast complete) sees `casts.<self>` one lower
/// than the measured overlay did; the `cost`/`cooldown` overlay sees
/// pre-payment resources, while `cast_time`'s overlay sees post-payment
/// ones (cost paid, cooldown armed); and a non-finite `damage.stats`
/// value can therefore fail closed "at a rotation decision" or "at cast
/// start". Every world includes the effective phase. A buff applied later
/// changes the NEXT read. Pinned: an objective-driven `cast_time` casts 10
/// vs 5 for a literal; a segment `duration` overlay 4 vs 2 (plain build);
/// a `cast_time` overlay 6 vs 3; a segmented action's action-level
/// `cooldown` reads the plain world (3 casts, not 6).
///
/// Cost: one `evaluate_phase` per read, so a `when` or `cost` reading
/// objectives pays one per rule per decision; a damaging action's overlay
/// world adds one `BuildState` clone (plus per-stat key clones) per read.
///
/// # Fail-closed
///
/// At its evaluation instant a value that is not finite is a run error
/// naming the field and the instant; `duration`/`cooldown`/`cost`/`gain`
/// additionally reject a negative result. [`ActionDamage::stats`] values
/// may legitimately be negative (a stat is not a quantity of anything), so
/// only finiteness is enforced there.
///
/// Deliberately NOT `#[non_exhaustive]`, unlike the compiled
/// [`crate::sim::CompiledValue`]: this is a CONFIG type, "number or
/// expression" is the whole idea, and a caller building or inspecting a
/// `SimDef` in Rust should be able to match it exhaustively.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum NumOrExpr {
    /// Literal value (backward compatible with 0.2.0 configs).
    Num(f64),
    /// Expression over the sim symbol space.
    Expr(String),
}

/// Hand-written (P8a) so a malformed value reports what was EXPECTED —
/// "expected a number (literal) or a string (expression)" — instead of
/// serde's "data did not match any variant of untagged enum". The
/// accepted inputs are exactly the untagged derive's: any JSON number →
/// [`NumOrExpr::Num`] (integers via the same `u64`/`i64` → `f64`
/// conversion the derive applied — lossy above 2^53, identically so),
/// any JSON string → [`NumOrExpr::Expr`].
/// Serialization is unchanged (still the untagged derive above).
impl<'de> Deserialize<'de> for NumOrExpr {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = NumOrExpr;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a number (literal) or a string (expression)")
            }
            fn visit_f64<E>(self, v: f64) -> Result<NumOrExpr, E> {
                Ok(NumOrExpr::Num(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<NumOrExpr, E> {
                Ok(NumOrExpr::Num(v as f64))
            }
            fn visit_i64<E>(self, v: i64) -> Result<NumOrExpr, E> {
                Ok(NumOrExpr::Num(v as f64))
            }
            fn visit_str<E>(self, v: &str) -> Result<NumOrExpr, E> {
                Ok(NumOrExpr::Expr(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<NumOrExpr, E> {
                Ok(NumOrExpr::Expr(v))
            }
        }
        d.deserialize_any(V)
    }
}

/// `0.0` — the same default the `f64` fields carried before these became
/// expression-valued, so `#[serde(default)]` on `cooldown`/`cost`/`gain`
/// keeps its 0.2.0 meaning.
impl Default for NumOrExpr {
    fn default() -> Self {
        NumOrExpr::Num(0.0)
    }
}

/// A number is always a literal: `NumOrExpr::from(40.0)` is
/// [`NumOrExpr::Num`], the pre-baked-constant path.
impl From<f64> for NumOrExpr {
    fn from(v: f64) -> Self {
        NumOrExpr::Num(v)
    }
}

/// A string is ALWAYS an expression, even when it looks like a number:
/// `NumOrExpr::from("40")` is [`NumOrExpr::Expr`] — a compiled program
/// that evaluates to 40, not the literal [`NumOrExpr::Num`]`(40.0)`. The
/// two agree on every value they produce (the grammar's numeric literals
/// are `f64`), so this is a representation difference, not a semantic
/// one — but it is the one place this type can be misread, and it does
/// cost a `Program` and an evaluation. Write `40.0.into()` for a
/// constant.
impl From<&str> for NumOrExpr {
    fn from(s: &str) -> Self {
        NumOrExpr::Expr(s.to_string())
    }
}

/// As [`From<&str>`][`NumOrExpr::from`]: a string is always an expression.
impl From<String> for NumOrExpr {
    fn from(s: String) -> Self {
        NumOrExpr::Expr(s)
    }
}

/// One resource (mana, spirit, fury, …): a capped pool that regenerates
/// continuously and is spent/gained by actions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceDef {
    /// Expression (over stats/conditions) for this resource's cap.
    pub max: String,
    /// Expression (over stats/conditions) for the per-second regen rate.
    pub regen_per_sec: String,
    /// Expression (over stats/conditions, like `max`) for the amount the
    /// pool holds when the fight starts: Rage starts empty where mana
    /// starts full.
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = the pool starts full, at its initial `max`: the
    /// pre-`initial` behavior, byte-identical for every config without it.
    ///
    /// # Evaluation instant
    ///
    /// Once, at the start of the run, after the initial state fold (the
    /// same world the initial `max` is read in). It must be finite and in
    /// `[0, max]`, else a run error naming the resource.
    ///
    /// # Interactions
    ///
    /// Nothing after the start reads it: a later `max` change clamps the
    /// amount as for any pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<String>,
    /// A RANDOM amount on top of [`ResourceDef::initial`]: the pool starts
    /// at `initial` plus a uniform draw from `[0, x)`. An accumulator
    /// whose phase at the pull is unknown (SimulationCraft's Thriving
    /// Growth starts anywhere below its threshold).
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = `initial` exactly, byte-identical to a config
    /// without the field.
    ///
    /// # Evaluation instant
    ///
    /// With `initial`, once, at the start of the run. It must be finite
    /// and `>= 0` with `initial + x` at most `max`, else a run error
    /// naming the resource.
    ///
    /// # Interactions
    ///
    /// - Needs `initial`, and a continuous pool: without the one or with
    ///   [`ResourceDef::units`] it is a compile error.
    /// - Monte Carlo draws once an iteration, from the stream
    ///   [`ActionDef::gain_random`] uses (no other roll moves). EV starts
    ///   at the mean, `initial + x / 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_random: Option<String>,
    /// Make the pool a set of DISCRETE RECHARGING UNITS — a World of
    /// Warcraft death knight's runes — instead of a continuous one. See
    /// [`UnitsDef`] for the semantics.
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = a continuous pool with linear regen, unchanged
    /// and byte-identical for every config without it.
    ///
    /// # Interactions
    ///
    /// With it, `max` is the number of units (a whole number, fixed for
    /// the run), `regen_per_sec` is the rate ONE recharging unit
    /// progresses at (the reciprocal of its recharge time), `initial` is
    /// a whole number of full units, and every cost and `gain` on the
    /// pool must be a whole number. A gain fills units (see
    /// [`UnitsDef`]); no `tick_objective` may be `per` the pool (a
    /// compile error).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<UnitsDef>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this resource.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ResourceDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] =
        &["max", "regen_per_sec", "initial", "initial_random", "units"];
}

/// A pool of discrete recharging units ([`ResourceDef::units`]): `max`
/// units, each either FULL, RECHARGING (with its own progress toward
/// full) or WAITING to start, at most [`UnitsDef::concurrent`] recharging
/// at once. A death knight's six runes, three recharging at a time:
/// spending two at once brings both back together, which no continuous
/// pool can do.
///
/// # Semantics
///
/// - The pool's sim word (`<resource>`) reads the FULL units, a whole
///   number. A cost is paid from full units only.
/// - Each unit spent starts recharging at progress 0 when fewer than
///   `concurrent` recharge; otherwise it waits. When a recharge completes
///   the unit is full again and the longest-waiting unit starts.
/// - Every recharging unit progresses at the pool's `regen_per_sec`
///   (units of progress per second), cached at the same fold points as a
///   continuous pool's regen: a rate change rescales the time left on
///   every recharge in flight (double the rate, half the time left).
/// - A cast starved of units waits until enough recharges complete (the
///   `k`-th completion at the current rate), as it waits on linear regen.
/// - The pool is CAPPED while every unit is full (`time_capped`).
/// - `initial` units start full; the rest start recharging (up to
///   `concurrent`, at progress 0) or waiting.
/// - A `gain` of `n` fills `n` units, at the landing, one at a time:
///   each a WAITING unit if there is one, else the RECHARGING unit with
///   the least progress (whose slot nobody takes, since nothing waits).
///   The other recharges keep their clocks. A full pool takes no more
///   (capped). SimulationCraft's rune refunds (Murderous Efficiency,
///   Runic Empowerment) fill runes this way.
///
/// # Fail closed
///
/// `concurrent` must be at least 1 (compile). `max` and `initial` must be
/// whole numbers and `max` may not change during the run; a cost must be
/// a whole number, and so must a `gain` (run errors naming the resource;
/// a gain's also names the action and the instant). A `tick_objective`
/// `per` the pool is a compile error. Unknown keys fail closed at
/// `sim::compile`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitsDef {
    /// How many units recharge at once. No default: name it.
    pub concurrent: u32,
    /// Unknown keys collected at parse; anything not `_`-prefixed fails
    /// closed at `sim::compile`, naming the resource.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl UnitsDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &["concurrent"];
}

/// One action the rotation can cast: timing, resource cost/gain, and an
/// optional damage effect.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionDef {
    /// Expression (over stats/conditions/sim-state; never pipeline
    /// stages/buckets) for the cast time in seconds. `"0"` = instant.
    ///
    /// # Default
    ///
    /// ABSENT (`None`) is valid ONLY for a segmented action, whose cast
    /// time is the sum of its [`ActionDef::segments`] durations. An
    /// action naming neither this field nor `segments` is a compile
    /// error, as is one naming both (the cast time would be stated
    /// twice).
    ///
    /// # Evaluation instant
    ///
    /// AT CAST START, after the cost is paid and the cooldown armed;
    /// must be finite and `>= 0`.
    ///
    /// # Interactions
    ///
    /// Mutually exclusive with [`ActionDef::segments`], as above. Rust
    /// callers migrating from the pre-segments `String` write
    /// `cast_time: Some("1".into())`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast_time: Option<String>,
    /// Cooldown in seconds, starting when the cast begins (`0.0` = none)
    /// or, with [`ActionDef::cooldown_from`] `landing`, when it lands.
    /// Literal or expression; an expression is evaluated AT CAST START
    /// (before the cost is deducted) and must be finite and `>= 0` —
    /// see [`NumOrExpr`].
    #[serde(default)]
    pub cooldown: NumOrExpr,
    /// Where [`ActionDef::cooldown`] starts: at the cast's start (the
    /// default) or at its landing. SimulationCraft's Summon Demonic
    /// Tyrant and Call Dreadstalkers, cast-time spells whose cooldowns run
    /// from the cast's end.
    ///
    /// # Default
    ///
    /// [`CooldownFrom::Start`]: armed at cast start, as before this field.
    ///
    /// # Evaluation instant
    ///
    /// The cooldown's VALUE is still evaluated at cast start (see
    /// [`ActionDef::cooldown`]); `landing` only moves where it is armed:
    /// at the landing, first in the landing transaction (before the
    /// `gain`, the damage and the procs), it becomes ready `cooldown`
    /// seconds later. Until then the action is not on cooldown:
    /// `cooldown.<name>` reads what it read before the cast (`0` for a
    /// first cast), and the trace's `cooldown_ready_at` at cast start is
    /// `None`.
    ///
    /// # Interactions
    ///
    /// - An instant cast lands at its start: the same as `start`.
    /// - A segmented action ([`ActionDef::segments`]) has no single
    ///   landing: `landing` on one is a compile error naming the action.
    /// - An unsegmented cast is never cancelled, so every landing-armed
    ///   cast arms its cooldown.
    #[serde(default, skip_serializing_if = "CooldownFrom::is_start")]
    pub cooldown_from: CooldownFrom,
    /// When [`ActionDef::cost`] is paid: at the cast's start (the
    /// default) or at its landing. SimulationCraft consumes a cast's
    /// charges and resources on execute, so a charge a cast-time spell
    /// spends starts recharging only when the cast ends (Shadow's Mind
    /// Blast).
    ///
    /// # Default
    ///
    /// [`CostFrom::Start`]: paid at cast start, as before this field.
    ///
    /// # Evaluation instant
    ///
    /// The cost is still checked (the cast begins only when it is
    /// affordable) and its VALUE evaluated at cast start; `landing` only
    /// moves the payment: first in the landing transaction (after a
    /// landing-armed cooldown, before the `gain`, the damage and the
    /// procs). `spent.<resource>` reads the cost from cast start, as
    /// with `start`.
    ///
    /// # Interactions
    ///
    /// - An instant cast lands at its start: the same as `start`.
    /// - A cast cut before it lands pays nothing (an `interrupt_cast`
    ///   `refund` then has nothing to give back).
    /// - A pool drained during the cast (another payer, a cap cut) gives
    ///   the landing what it holds: it never goes below empty.
    /// - A segmented action ([`ActionDef::segments`]) has no single
    ///   landing: `landing` on one is a compile error naming the action.
    #[serde(default, skip_serializing_if = "CostFrom::is_start")]
    pub cost_from: CostFrom,
    /// Per-action override of [`SimDefaults::gcd`] — the global cooldown
    /// THIS action triggers when it begins. `0` makes the action OFF the
    /// GCD (it neither waits for nor arms the lock, even when the
    /// defaults block sets one).
    ///
    /// # Default
    ///
    /// ABSENT (`None`) = inherit [`SimDefaults::gcd`], whose own default
    /// is no GCD. A present value here always wins.
    ///
    /// # Evaluation instant
    ///
    /// AT CAST START, as [`SimDefaults::gcd`] documents.
    ///
    /// # Interactions
    ///
    /// Every interaction is [`SimDefaults::gcd`]'s, applied to the
    /// resolved value: what "GCD-bound" means, how the lock overlaps
    /// `cast_time`, how it orders against rotation priority, segments,
    /// cancels, and free casts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcd: Option<NumOrExpr>,
    /// Resource cost paid when the cast begins, by resource name. Literal
    /// or expression; an expression is evaluated AT CAST START, and also
    /// at every decision point that checks whether this action is
    /// affordable — see [`NumOrExpr`] for why a cost expression is
    /// re-checked rather than predicted.
    #[serde(default)]
    pub cost: BTreeMap<String, NumOrExpr>,
    /// Resource gained when the cast completes, by resource name (e.g.
    /// basic/generator skills). Literal or expression; an expression is
    /// evaluated AT CAST COMPLETE and must be finite and `>= 0` — see
    /// [`NumOrExpr`].
    #[serde(default)]
    pub gain: BTreeMap<String, NumOrExpr>,
    /// A RANDOM gain on top of [`ActionDef::gain`], by resource name: each
    /// entry adds a uniform draw from `[0, x)` to the same credit.
    /// SimulationCraft's Thriving Growth (a bleed tick adds a uniform
    /// amount to an accumulator that grows a vine at its threshold).
    ///
    /// # Default
    ///
    /// Empty: the gain is `gain`'s alone, byte-identical to a config
    /// without the field.
    ///
    /// # Evaluation instant
    ///
    /// `x` AT CAST COMPLETE, with `gain` (literal or expression, finite
    /// and `>= 0`), and one fresh draw there per entry.
    ///
    /// # Interactions
    ///
    /// - A resource in both maps gets ONE credit, the sum: one resource
    ///   event, one cap, and `overflow.<resource>` is the sum's loss. A
    ///   resource only here is credited as a `gain` of `0` would be.
    /// - Monte Carlo draws from a stream of the iteration's own, so adding
    ///   the field moves no other roll. EV credits the mean, `x / 2`.
    /// - A pool of discrete units ([`ResourceDef::units`]) takes whole
    ///   units only: naming one is a compile error, as is an unknown
    ///   resource.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gain_random: BTreeMap<String, NumOrExpr>,
    /// This action's damage effect, if any (omit for utility-only casts).
    #[serde(default)]
    pub damage: Option<ActionDamage>,
    /// Per-action override of [`SimDefaults::measure`] — the instant THIS
    /// action's casts are measured at (see [`Measure`] for the semantics,
    /// the default, and the interactions). `None` (the default) defers to
    /// the `defaults` block; two actions in one rotation may resolve to
    /// different instants.
    ///
    /// Irrelevant for an action only ever cast FREE by a proc's
    /// `cast_action` effect: a free cast begins and completes at the
    /// firing proc's instant and is always measured live there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<Measure>,
    /// How this action's measured HITS are sampled for crit in
    /// `Mode::MonteCarlo`, and how the crit-gated procs of this cast are
    /// weighted in `Mode::Expected`. Same policy type as
    /// [`SimDefaults::proc_rolls`] and [`ProcDef::rolls`].
    ///
    /// # Default
    ///
    /// ABSENT = inherit [`SimDefaults::proc_rolls`], whose own default is
    /// [`ProcRolls::PerCast`]. The resolution is
    /// `crit_rolls ?? defaults.proc_rolls ?? per_cast`; a present value
    /// here always wins over the defaults block. Under the resolved
    /// `per_cast` nothing changes: one crit mask per cast, shared by all
    /// its hits.
    ///
    /// # Evaluation instant
    ///
    /// Resolved once at compile time. The hit count it samples over is the
    /// cast's measured `hits_per_use`, read from the cast's world
    /// snapshot at the action's [`Measure`] instant (the same value its
    /// damage is multiplied by).
    ///
    /// # Interactions
    ///
    /// - [`SimDefaults::proc_rolls`]: this field's fallback, as above.
    /// - [`ProcDef::rolls`]: UNCHANGED. It governs only how many rolls a
    ///   proc is presented; this field governs how many crit samples the
    ///   cast's damage draws. The two axes cross freely.
    /// - Under a resolved `per_hit` in Monte Carlo each hit samples its
    ///   OWN crit and the damage credited is the sum. A `per_hit`
    ///   `on_crit`/`on_non_crit` proc rolls once per hit against that
    ///   hit's own result; a `per_cast` one gates on ANY hit crit
    ///   (`on_crit`) or ANY hit not crit (`on_non_crit`).
    /// - In `Mode::Expected`, with `p` the crit chance and `n` the
    ///   measured hits, a `per_cast` `on_crit` proc's weight follows as
    ///   `1 - (1 - p)^n` (`on_non_crit`: `1 - p^n`); `icd > 0` `per_hit`
    ///   procs fire at most once per cast, with probability
    ///   `1 - (1 - q)^n`, `q = chance * p` (`* (1 - p)` for
    ///   `on_non_crit`).
    /// - WHO MOVES: only an action that resolves to `per_hit` AND whose
    ///   plan has events AND whose measured `n != 1` (`n = 0` included:
    ///   it presents NO crit-gated roll at all, whereas `per_cast` still
    ///   presents one). That is not limited
    ///   to plans with a `"crit"` event: with any event, the sampled
    ///   pipeline draws `n` independent branch masks per cast instead of
    ///   one. And a crit-gated proc moves in EV even with NO `"crit"`
    ///   event: the crit chance is then `p = 0`, so `on_non_crit` gets
    ///   `p_hit = 1` and a `per_hit` `on_non_crit` proc with `icd > 0`
    ///   changes from up to `n x chance` per cast to ONE accumulation of
    ///   `1 - (1 - chance)^n` (pinned by
    ///   `ev_per_hit_icd_on_non_crit_moves_without_a_crit_event`).
    /// - At `n = 0` (a resolved `per_hit`, events, zero measured hits) no
    ///   crit sample is drawn and NO crit-gated proc roll is presented,
    ///   in either mode; `per_cast` still presents one (pinned by
    ///   `per_hit_crit_sampling_presents_no_crit_gated_roll_at_zero_hits`).
    /// - `on_cast` and `on_hit` procs are unaffected by this field (they
    ///   read no crit). A `per_hit` `icd: 0` crit-gated proc is unchanged
    ///   too: `n` accumulations of `chance × p` (pinned by
    ///   `ev_per_hit_icd0_proc_is_unchanged_by_crit_sampling`).
    /// - COST: per-hit sampling evaluates the sampled pipeline once per
    ///   hit (up to `PER_HIT_ROLL_LIMIT` = 10 000 per cast) instead of
    ///   once per cast. It stays allocation-free: only the crit COUNT is
    ///   kept, never per-hit masks.
    /// - `n = 1`, or a plan with no events at all, is identical to
    ///   `per_cast`, byte-for-byte, BY CONSTRUCTION: the executor takes
    ///   the `per_cast` path outright (a per-hit sum can differ from
    ///   `damage * n` by an ulp). The whole-count rule still runs first.
    /// - A fractional `hits_per_use` (or one over the roll limit) under a
    ///   resolved `per_hit` is a run error, since per-hit sampling needs
    ///   a whole count.
    /// - Proc-fired FREE casts of this action (`cast_action`) are out of
    ///   scope: they keep their unsampled expected damage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crit_rolls: Option<ProcRolls>,
    /// Seconds between this action's landing and its IMPACT: a
    /// projectile's travel. The cast's `on_hit`, `on_crit` and
    /// `on_non_crit` procs roll at the impact, against the crit outcome
    /// sampled at the landing, in the world the impact lands in.
    ///
    /// # Default
    ///
    /// ABSENT (or `0`) = no travel: the hit procs roll in the landing's
    /// own transaction, exactly as before this field existed.
    ///
    /// # Evaluation instant
    ///
    /// A bare literal, read at `sim::compile` (finite and `>= 0`, else a
    /// compile error). The crit outcome (and, under `crit_rolls:
    /// per_hit`, the crit count) and the measured `hits_per_use` are
    /// taken at the landing; each proc's `chance`, ICD gate and effects
    /// are read at the impact, `travel` seconds later.
    ///
    /// # Interactions
    ///
    /// - Moves only the HIT procs. The damage, `gain`, the action's own
    ///   `effects` and its `on_cast` procs stay at the landing, and so do
    ///   its bank deposits, except into a bank with
    ///   [`BankDef::impact_scale`], whose deposit is made at the impact
    ///   (before the hit procs roll).
    /// - The impact is its own event, in the rest class under
    ///   [`EventOrder::CompletionsFirst`] (like a delayed free cast). An
    ///   impact past the horizon never happens; one exactly at it does.
    /// - `Mode::Expected` refuses a plan with any travel (a run error):
    ///   an expected-value roll at a later instant is not modeled.
    /// - A segmented action with travel is a compile error (out of
    ///   scope). A proc-fired free cast of this action has no impact:
    ///   with [`ActionDef::free_cast_procs`] its hit procs roll at its own
    ///   landing, so travel does nothing for it either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel: Option<f64>,
    /// Whether this action's damage needs its IMPACT: a projectile still
    /// in flight when the fight ends deals nothing (SimulationCraft drops
    /// a travel event pending at the iteration's end).
    ///
    /// # Default
    ///
    /// `false`: the damage is credited at the landing whatever the
    /// [`ActionDef::travel`], exactly as before this field existed.
    ///
    /// # Evaluation instant
    ///
    /// A plain bool, read at `sim::compile`. At run time the damage is
    /// still measured and sampled at the landing (its RNG draws
    /// unchanged); when the impact, `travel` seconds later, falls past
    /// the fight horizon, the landing credits `0` instead. An impact
    /// exactly at the horizon happens, as for [`ActionDef::travel`].
    ///
    /// # Interactions
    ///
    /// - Applies to a FREE cast of this action too (a proc's
    ///   `cast_action`, a [`EffectDef::DelayedCast`], a periodic tick, a
    ///   swing): its impact is `travel` seconds after its instant, though
    ///   a free cast rolls no impact procs (see [`ActionDef::travel`]).
    /// - Only the damage: `gain`, effects, procs and bank deposits are
    ///   unchanged.
    /// - Requires `travel > 0` (a compile error otherwise: there is no
    ///   impact to wait for).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub damage_needs_impact: bool,
    /// Whether a FREE cast of this action (an [`EffectDef::CastAction`] or
    /// [`EffectDef::DelayedCast`] landing, or a swing of a
    /// [`SimDef::swings`] timer) samples its crit and rolls its
    /// hit procs, as a rotation cast's landing does: a meteor a proc
    /// calls whose crits feed a crit-streak buff.
    ///
    /// # Default
    ///
    /// `false`: a free cast rolls no procs and its damage is EV/branch-
    /// blended, exactly as before this field existed (no RNG draw, so
    /// every config without it is byte-identical).
    ///
    /// # Evaluation instant
    ///
    /// A plain bool, read at `sim::compile`. At run time, in
    /// `Mode::MonteCarlo`, the free cast's damage is SAMPLED at its
    /// instant like a landing's (one crit draw, the outcome's damage
    /// credited, its bank deposits by the drawn mask), then, after its
    /// `effects`, the `on_hit`, `on_crit` and `on_non_crit` procs that
    /// consider this action roll against that outcome, in that order.
    /// `on_cast` and `on_start` procs still never roll for a free cast
    /// (it has no cast pipeline).
    ///
    /// # Interactions
    ///
    /// - Chaining must end: a hit-triggered proc that considers this
    ///   action (names it, or has no `actions` filter) may
    ///   `cast_action` or `delayed_cast` another action, whose own free
    ///   cast, if it has this flag, rolls its hit procs in turn (a
    ///   Rampage strike that procs a Slayer's Strike). A cycle — an
    ///   action reachable again from itself this way — is a compile
    ///   error naming it, so the recursion is bounded by the number of
    ///   actions.
    /// - One crit draw per free cast: a `crit_rolls: per_hit` action
    ///   whose free cast measures more than one hit is a run error (out
    ///   of scope).
    /// - `Mode::Expected` refuses a plan with this flag set (a run
    ///   error): an expected-value roll from a free cast is not modeled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub free_cast_procs: bool,
    /// How a ROTATION cast of this action holds the [`SimDef::swings`]
    /// timers: SimulationCraft delays a melee class's auto-attacks around
    /// its cast-time spells and channels (a Demon Hunter's The Hunt
    /// pushes the swings back; a swing due during Eye Beam is lost). See
    /// [`SwingHold`] for the two holds.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): the cast leaves every swing alone, exactly as
    /// before this field existed (a Warrior keeps swinging through
    /// Bladestorm).
    ///
    /// # Evaluation instant
    ///
    /// Read at `sim::compile`. `push` acts once, at the cast's start,
    /// after its `cast_time` is evaluated; `skip` is checked at each
    /// swing's landing while the channel is in flight.
    ///
    /// # Interactions
    ///
    /// - `push` needs a `cast_time` and `skip` needs `segments` (a
    ///   compile error naming the action otherwise).
    /// - Only rotation casts hold: a proc's free cast of the action and
    ///   an in-cast ([`Rule::while_casting`]) cast never do.
    /// - A cancelled channel ([`Rule::interrupt`]) stops holding at the
    ///   cancel; [`SimDefaults::channel_lag`] after a channel holds
    ///   nothing.
    /// - Buff-gated swings ([`SwingDef::buff`]) are held like any other
    ///   while running; an idle one has nothing to hold.
    /// - A swing with [`SwingDef::ignore_hold`] is never held (a pet's
    ///   melee through its owner's channel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing_hold: Option<SwingHold>,
    /// Buffs this action applies when its cast COMPLETES — one
    /// application per entry, in list order.
    ///
    /// DEPRECATED (kept for 0.x; prefer [`ActionDef::effects`]): sugar
    /// for an `effects` list of `{ "apply_buff": … }` entries, one per
    /// name, in this list's order — the desugared form compiles
    /// byte-for-byte identically, and EVERYTHING on
    /// [`ActionDef::effects`] (the instant, list order, repeats, the
    /// three-axes rule) applies to this field verbatim; the semantics
    /// are documented THERE, once. Setting this alongside an explicit
    /// `effects` list is a compile error (ambiguous order); migrate the
    /// sugar into the list.
    ///
    /// NB the ARITY differs from [`ProcDef::apply_buff`], which is a
    /// single `Option<String>` rather than a list. Same key, same
    /// concept, different shape: writing `"apply_buff": ["x"]` on a proc
    /// is a serde type error, and `"apply_buff": "x"` on an action is
    /// too. The harmonization the 0.3.0 docs deferred to ROADMAP is
    /// [`ActionDef::effects`]/[`ProcDef::effects`]: one list shape on
    /// both entities.
    ///
    /// Fail-closed at `sim::compile`: a name that is not a defined buff.
    #[serde(default)]
    pub apply_buff: Vec<String>,
    /// Ordered list of effects this action executes when its cast
    /// COMPLETES — each `{ "apply_buff": … }` entry is one application of
    /// the named buff, routed through its [`BuffDef::on_reapply`] policy
    /// exactly as a proc application is. Empty (the default) means this
    /// action applies nothing, which is every rtce 0.2.0 config; the
    /// deprecated [`ActionDef::apply_buff`] sugar desugars into this list
    /// (naming both on one action is an "ambiguous order" compile
    /// error).
    ///
    /// This is the first-class replacement for the "icd equals the gating
    /// action's cooldown" trick a 0.2.0 config needed in order to coerce
    /// per-action buff application out of a globally-triggered
    /// [`ProcDef`].
    ///
    /// A `{ "cast_action": … }` entry is NOT allowed here — proc-only.
    /// An action free-casting an action reopens the recursion the
    /// free-cast guard closed (A→B→A), and a bounded-depth chain design
    /// should be chosen by a config that needs one (see `ROADMAP.md`);
    /// `sim::compile` rejects it with exactly that explanation.
    ///
    /// # Where it lands
    ///
    /// AFTER this cast's own damage is measured and credited, and BEFORE
    /// any of this cast's proc rolls — see the [`crate::sim`] module docs
    /// for the full cast-complete order and what each step can see. The
    /// two consequences worth knowing here: the applying cast does NOT
    /// benefit from the buff it applies, and a proc rolled by that cast
    /// DOES see it.
    ///
    /// # Within one list
    ///
    /// Entries are applied in LIST order, and a buff repeated in the list
    /// is applied that many times — under `add_independent` that is two
    /// instances; under `refresh` the second application simply replaces
    /// the first.
    ///
    /// # What a later entry sees: TWO axes — one world per cast (P8c)
    ///
    /// Each axis is deliberate and each is pinned:
    ///
    /// - **Sim STATE is SEQUENTIAL.** The slot array is refreshed per
    ///   application, so a later entry sees earlier entries' live windows,
    ///   STACK COUNTS and resource amounts. A [`BuffDef::duration`]
    ///   expression reads this axis: `"2 * (1 + stacks.earlier)"` works
    ///   and means what it says.
    /// - **The measured WORLD is the cast's ONE snapshot** — the
    ///   effective build AND the effective phase, captured together at
    ///   the action's [`Measure`] instant, before the list runs. A
    ///   SNAPSHOT [`TickObjective`] magnitude reads this axis: an
    ///   `["empower", "ailment"]` list gives the ailment neither
    ///   `empower`'s bucket contribution nor a condition `empower`
    ///   drives — put `empower` on an earlier CAST if that is what you
    ///   want. LIST ORDER cannot change a captured rate.
    ///
    /// The second axis is P8c's one deliberate behavior fix. Through
    /// 0.3.0 the build was frozen but the PHASE stayed live, so for a
    /// snapshot `tick_objective` whose objective read a condition, list
    /// order alone doubled the captured rate — invisibly, since
    /// [`crate::sim::SimReport`]'s integrated columns (`uptime`,
    /// `avg_stacks`) were identical either way. Both orderings now
    /// capture the pre-list world; pinned — the equality AND the
    /// literal — by `a_same_list_snapshot_capture_reads_one_frozen_world`.
    ///
    /// What the snapshot buys, and what the P7d build-freeze was always
    /// for, still holds: the two action paths agree, in every list
    /// order. A DAMAGING action's world carries its
    /// [`ActionDamage::stats`] overlay (so an ailment inherits the
    /// magnitude of the hit that applied it — PoE2 semantics), and a
    /// UTILITY action's carries the plain effective build; the same list
    /// means the same thing on both. The PROC path is deliberately
    /// different and unchanged: a proc-applied buff captures the LIVE
    /// ambient world at the fire, with no action's overlay on it —
    /// sequential across the proc's own effects list (the P8b rule).
    ///
    /// # Segmented actions
    ///
    /// On a SEGMENTED action ([`ActionDef::segments`]) this list runs once,
    /// at the LAST landing, after that segment's own
    /// [`SegmentDef::effects`], and reads the ONE world that last landing
    /// measured — never an earlier segment's, and never a world of its
    /// own. That is: the last segment's [`ActionDamage::stats`] overlay if
    /// it deals damage; the plain effective build and phase if it is a
    /// wind-up (no damage); and, if it measures at `cast_start`, the world
    /// captured at THAT segment's start rather than at its landing. So a
    /// snapshot `tick_objective` applied here inherits the final hit's
    /// magnitude, exactly as it would from an unsegmented action's one
    /// hit; pinned by
    /// `action_effects_on_a_segmented_action_capture_the_last_segments_world`.
    ///
    /// # Elsewhere
    ///
    /// Run by a proc-triggered FREE cast of this action (a `cast_action`
    /// proc effect) too, under that free cast's own world — measured
    /// LIVE at the firing proc's instant, never the triggering cast's
    /// snapshot ([`Measure`]'s free-cast boundary). An effect here is an
    /// effect OF the action, like `gain` and `damage`, not part of the
    /// cast pipeline (cost, cooldown, further proc rolls) that the
    /// free-cast path deliberately skips. And because `cast_action`
    /// cannot appear in THIS list, a free cast never starts another
    /// through its own effects (only through the hit procs that
    /// [`ActionDef::free_cast_procs`] rolls).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectDef>,
    /// The ordered segments of a MULTI-LANDING cast (a channel, a combo
    /// string, a wind-up followed by a slam): one cast, several landings,
    /// each with its own damage and effects. See [`SegmentDef`].
    ///
    /// # Default
    ///
    /// Empty: an ordinary single-landing action driven by
    /// [`ActionDef::cast_time`]. A one-segment action reproduces an
    /// unsegmented cast's landing exactly.
    ///
    /// # Evaluation instant
    ///
    /// Structure is fixed at compile time. Cost and cooldown are paid and
    /// armed at cast START, once per cast, exactly as for an unsegmented
    /// action. Each segment's own `duration`, damage and effects are
    /// evaluated at the instants [`SegmentDef`] documents. The action's
    /// own [`ActionDef::gain`] and [`ActionDef::effects`] run only when
    /// the LAST segment lands (full completion).
    ///
    /// # Interactions
    ///
    /// - Mutually exclusive with `cast_time`, and with action-level
    ///   `damage` (damage lives on the segments): either combination, or
    ///   neither `cast_time` nor `segments`, is a compile error naming
    ///   the action.
    /// - A segmented action cannot be named by any proc's `cast_action`
    ///   effect (free casts of segmented actions are out of scope; a
    ///   compile error), and no segment may itself carry a `cast_action`
    ///   effect.
    /// - [`ActionDef::measure`] is the per-segment default; see
    ///   [`SegmentDef::measure`].
    /// - The reserved sim words `segments_done` / `segments_remain`
    ///   (default `0`; evaluation instant: read live wherever a sim
    ///   expression is evaluated). `segments_done` is incremented at each
    ///   landing BEFORE that landing's measure, so a segment's own
    ///   `damage.stats` sees itself counted (`1` at segment 0);
    ///   `segments_remain` is the segments not yet landed (`n -
    ///   segments_done`). At the last landing they read `n` / `0`
    ///   through the WHOLE landing transaction (measure, effects, proc
    ///   rolls) and reset to `0` only after its proc rolls. They describe
    ///   the in-flight ROTATION cast: `0` when none is in flight (so
    ///   `0` for an unsegmented rotation cast and at every rotation
    ///   decision — a `when` reading them cannot wedge the rotation),
    ///   except higher rules' `when` during a player-cancel scan
    ///   ([`Rule::interrupt`]), which reads the boundary's values (the
    ///   scanned winner's COST is still checked with both at `0`, the
    ///   world its cast start pays in). A
    ///   proc-fired FREE cast at a landing of a segmented cast reads THAT
    ///   cast's values (like a proc `chance` at that instant), whatever
    ///   the free cast's own action is.
    /// - COST: an overlay world — an overlay `BuildState` clone plus its
    ///   phase clone — is built once per DAMAGING or effect-bearing
    ///   LANDING (or start, under `cast_start`) rather than once per
    ///   cast; a wind-up last segment builds one only when the action has
    ///   effects, and a wind-up with nothing to run builds none. That is
    ///   the only allocation segments add to the run loop, and it is paid
    ///   per landing, never per hit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<SegmentDef>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this action.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ActionDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "cast_time",
        "cooldown",
        "cooldown_from",
        "cost_from",
        "gcd",
        "cost",
        "gain",
        "gain_random",
        "damage",
        "measure",
        "apply_buff",
        "effects",
        "crit_rolls",
        "travel",
        "damage_needs_impact",
        "free_cast_procs",
        "swing_hold",
        "segments",
    ];
}

/// Where an action's cooldown starts ([`ActionDef::cooldown_from`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownFrom {
    /// At the cast's start (the default).
    #[default]
    Start,
    /// At the cast's landing.
    Landing,
}

impl CooldownFrom {
    /// Whether this is the default, [`CooldownFrom::Start`] (left out
    /// when serialized).
    #[must_use]
    pub fn is_start(&self) -> bool {
        *self == CooldownFrom::Start
    }
}

/// When an action pays its cost ([`ActionDef::cost_from`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostFrom {
    /// At the cast's start (the default).
    #[default]
    Start,
    /// At the cast's landing.
    Landing,
}

impl CostFrom {
    /// Whether this is the default, [`CostFrom::Start`] (left out when
    /// serialized).
    #[must_use]
    pub fn is_start(&self) -> bool {
        *self == CostFrom::Start
    }
}

/// How a rotation cast holds the swing timers
/// ([`ActionDef::swing_hold`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwingHold {
    /// At the cast's start, every pending swing lands `cast_time`
    /// seconds later than it would have; its period is unchanged (a
    /// later haste change rescales the pushed swing as usual). A cast
    /// time of `0` pushes nothing.
    Push,
    /// A swing coming due while this channel is in flight — from its
    /// start up to, but not at, its LAST landing — does not land: no
    /// free cast, no procs. The swing's clock restarts at its due time,
    /// the next swing one period (evaluated then) later. A swing due at
    /// a non-last segment's landing is lost; one due at the last
    /// landing lands.
    ///
    /// This is the general "auto attacks held back during a channel"
    /// mechanism (Eye Beam, Fists of Fury): a model that delays swings
    /// through a channel uses it rather than a channel-specific rule.
    Skip,
}

/// One segment of a segmented [`ActionDef`]: a landing with its own
/// timing, damage and effects.
///
/// # Landing order
///
/// A segment lands, at its boundary instant, in this order (a
/// one-segment action reproduces an unsegmented cast's completion
/// exactly): the action's `gain` (last segment only); the action's
/// `casts.<action>` count (first segment only); `segments_done` is
/// incremented (so this segment's own measure sees itself counted);
/// this segment's damage, measured and credited; the cast ends (last
/// segment only); this segment's `effects` in list order; the action's
/// `effects` (last segment only); proc rolls (`on_cast` at the first
/// landing only, then this segment's `on_hit`, `on_crit`,
/// `on_non_crit`); `segments_done` and `segments_remain` reset to `0`
/// (last segment only — so the whole transaction above read `n` / `0`);
/// then, for any other segment, the player-cancel check
/// ([`Rule::interrupt`]: if the starting rule interrupts and a higher
/// rule is eligible, the cast ends here and that rule's action begins
/// at this instant), and otherwise the next segment starts (its
/// `duration` is evaluated, a `cast_start` world captured, its landing
/// scheduled).
/// The canonical diagram is in the `sim` module docs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SegmentDef {
    /// Seconds from the previous boundary (the cast start, for segment 0)
    /// to this segment landing.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// AT THIS SEGMENT'S START (the previous landing, or cast start for
    /// segment 0), under the live world there; must be finite and
    /// `>= 0`. See [`NumOrExpr`].
    ///
    /// # Interactions
    ///
    /// `0` is an instant segment: it lands synchronously at its start
    /// instant and is measured at the landing position whatever `measure`
    /// says (the instant-cast rule). A cast whose every segment is `0` is
    /// an instant cast and counts against the zero-time chain limit.
    /// A landing at exactly the horizon is drained like a completion;
    /// segments that would land after it never land, while the damage,
    /// effects and proc rolls of segments that did land stand.
    pub duration: NumOrExpr,
    /// This segment's damage effect. Same shape and `damage.stats`
    /// rules as [`ActionDef::damage`].
    ///
    /// # Default
    ///
    /// ABSENT: a wind-up segment, with no hits and no damage.
    ///
    /// # Evaluation instant
    ///
    /// The segment's resolved [`Measure`] instant (see
    /// [`SegmentDef::measure`]).
    ///
    /// # Interactions
    ///
    /// Mutually exclusive with action-level `damage`. With
    /// `rolls: "per_cast"`, hit-trigger procs roll once per DAMAGING
    /// segment; [`ActionDef::crit_rolls`] applies to each segment's own
    /// measured hits.
    #[serde(default)]
    pub damage: Option<ActionDamage>,
    /// Effects this segment executes when it lands, in list order.
    ///
    /// # Default
    ///
    /// Empty: the segment applies nothing.
    ///
    /// # Evaluation instant
    ///
    /// At this segment's landing, after its damage is credited and before
    /// the action-level `effects` and the proc rolls.
    ///
    /// # Interactions
    ///
    /// The same rules as [`ActionDef::effects`], except that a
    /// `cast_action` effect is a compile error here (recursion). The list
    /// reads THIS segment's measured world; the action-level list that
    /// follows it at the last landing reads the last segment's (see
    /// [`ActionDef::effects`]'s "Segmented actions" section).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectDef>,
    /// Per-segment override of the measurement instant.
    ///
    /// # Default
    ///
    /// ABSENT: resolved at compile time as
    /// `segment.measure ?? action.measure ?? defaults.measure`.
    ///
    /// # Evaluation instant
    ///
    /// `cast_complete` measures at THIS segment's landing; `cast_start`
    /// at THIS segment's start.
    ///
    /// # Interactions
    ///
    /// An instant segment (`duration` 0) is always measured at the
    /// landing position. See [`Measure`] for the instants' semantics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<Measure>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this segment.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SegmentDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] =
        &["duration", "damage", "effects", "measure"];
}

/// Per-cast stat overrides folded onto the `Plan`'s `BuildState` before the
/// `damage_objective` is evaluated for this cast. `hits_per_use` (default
/// `1.0` when absent) is read directly by the executor as the per-cast hit
/// count rather than fed into the `Plan` as a stat.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionDamage {
    /// Stat name → override value, applied only while resolving this
    /// action's damage. Literal or expression; an expression is evaluated
    /// at the action's MEASURED instant ([`Measure`] — cast complete by
    /// default, cast start under `measure: "cast_start"`), ONCE per cast
    /// (the same evaluated overlay feeds the damage query and the
    /// `on_crit` proc weight), and need only be FINITE — a stat may
    /// legitimately be negative. `hits_per_use` lives in this map and
    /// follows the same rule. See [`NumOrExpr`].
    ///
    /// Under the DEFAULT measure the completion instant has internal
    /// ORDER (stated in full in the [`crate::sim`] module docs), and
    /// these expressions are evaluated at a fixed point within it: AFTER
    /// this action's [`ActionDef::gain`] is credited and after its own
    /// cast is counted, and BEFORE both this action's
    /// [`ActionDef::effects`] and any of this cast's proc rolls. So an
    /// expression here reads a resource at its POST-gain amount, and
    /// `casts.<this action>` INCLUDES the cast being resolved (`1` on the
    /// first cast, never `0`). Under `cast_start` both readings shift to
    /// the cast-start world: the resource is post-cost/pre-gain, and the
    /// in-flight cast is NOT counted — see [`Measure`].
    ///
    /// NEITHER kind of buff this cast applies is visible: not one applied
    /// by its own procs, and not one in its own
    /// [`ActionDef::effects`] list. Same reason for both, and it is the
    /// point rather than a limitation — a hit cannot be changed by what it
    /// causes. The effects-list case is the newer and more surprising one,
    /// since that buff is written on the action ITSELF and still does not
    /// reach the action's own damage.
    ///
    /// PRECEDENCE: a [`crate::scenario::Phase`] `stats` override for the
    /// same stat WINS over this overlay (phase > overlay > build — the
    /// phase is written last into the slot array). Overriding a stat here
    /// is therefore not a guarantee for the phases that also name it.
    #[serde(default)]
    pub stats: BTreeMap<String, NumOrExpr>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming the owning action.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ActionDamage {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &["stats"];
}

/// What happens when a buff is applied while it is ALREADY active — the
/// per-mechanic collapse of the engine's unified instance list (see the
/// P7 design spec's "Stack model — Approach B" decision).
///
/// The default, [`ReapplyPolicy::Refresh`], is rtce 0.2.0's only behavior:
/// a buff is one window, and reapplying it resets that window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReapplyPolicy {
    /// One instance, its expiry reset to `now + duration`. The binary
    /// buff — and the degenerate case of the whole instance model, which
    /// is why it is the default and why [`BuffDef::max_stacks`] must be
    /// `1` alongside it.
    ///
    /// With a SNAPSHOT [`BuffDef::tick_objective`], the replacement
    /// re-captures the rate UNCONDITIONALLY — so a reapplication in a
    /// weaker moment LOWERS the DoT, which is exactly the opposite of
    /// [`ReapplyPolicy::Strongest`]. Pick deliberately between them.
    #[default]
    Refresh,
    /// Count `+1` up to [`BuffDef::max_stacks`], then EVERY instance's
    /// expiry is reset to `now + duration` — one shared clock, so the
    /// whole stack falls off together (PoE2 charges). At the cap no new
    /// instance is added, but the shared clock is still reset.
    ///
    /// With a SNAPSHOT [`BuffDef::tick_objective`], the shared clock moves
    /// EXPIRIES ONLY: an existing instance keeps the rate it captured,
    /// however long its window is subsequently extended for. Two
    /// consequences worth knowing before choosing this policy — at the cap
    /// the incoming application captures nothing at all (no instance is
    /// added, so its rate is discarded while the clock still resets), and
    /// a continuously-refreshed capped stack can therefore ride a rate
    /// captured arbitrarily long ago.
    AddRefreshAll,
    /// Count `+1` up to [`BuffDef::max_stacks`] on ONE shared clock that
    /// only the FIRST application starts: a later application adds a
    /// stack (none at the cap) but leaves the expiry where it is, so the
    /// whole stack falls off `duration` after it was opened
    /// (SimulationCraft's stacking buffs that do not refresh: Balance's
    /// Starlord). Snapshot rates behave as under
    /// [`ReapplyPolicy::AddRefreshAll`]: an added instance captures, an
    /// application at the cap captures nothing.
    AddKeep,
    /// A new instance with its OWN duration, expiring independently
    /// (PoE2 poison). At [`BuffDef::max_stacks`] the earliest-expiring
    /// instance is evicted to make room — the earliest-EXPIRING, not the
    /// weakest, so with a SNAPSHOT [`BuffDef::tick_objective`] a capped
    /// stack can evict a strong instance in favour of a weak one.
    AddIndependent,
    /// ASYNCHRONOUS stacks (SimulationCraft's `asynchronous` stack
    /// behaviour; WoW Retribution's Judgment debuff). Each application
    /// adds an instance with its OWN expiry, exactly as
    /// [`ReapplyPolicy::AddIndependent`] does — but a stack SPENT by
    /// [`EffectDef::RemoveStack`] ends no window: it bumps a per-buff
    /// `spent` counter instead, and the LIVE stack count is
    /// `instances − spent`. That count is what everything reads:
    /// `stacks.<buff>`, the per-stack contribution scaling, a live
    /// `tick_objective`'s `rate × stacks`, `avg_stacks`, the trace's
    /// stack numbers, and the cap; `buff.<buff>` is `count > 0`.
    ///
    /// - **Expiry**: an instance whose window closes is removed as usual,
    ///   so the count drops by one per expiring instance (an application
    ///   of 2 at once that expires drops 2).
    /// - **Zero**: whenever the count reaches `0` — by spends or by
    ///   expiries — the buff ends WHOLE: every remaining instance and its
    ///   timer is cleared and `spent` resets to `0`, so a pending timer
    ///   of an already-spent stack can never eat a stack of a later
    ///   application. [`EffectDef::RemoveBuff`] does the same.
    /// - **Cap**: [`BuffDef::max_stacks`] caps the LIVE count. At the
    ///   cap an application does what `add_independent`'s does: the
    ///   earliest-expiring instance is evicted for the new one and the
    ///   count stands. Spends are not attached to instances, so the
    ///   evicted window is simply the earliest timer, spent or not.
    /// - `buff_remaining.<buff>` is the longest remaining window, as for
    ///   every policy.
    ///
    /// Worked (two stacks per application, 18 s windows): apply at 0 →
    /// 2; spend at 1 → 1; apply at 5 → 3; at 18 the t=0 pair expires →
    /// 1; at 23 the t=5 pair expires → 0, the buff ends. Pinned with the
    /// `add_independent` contrast (which spends the earliest window, so
    /// reads 2 from 18 to 23) in `tests/async_stacks.rs`.
    ///
    /// Fail-closed at compile: a SNAPSHOT [`BuffDef::tick_objective`] (a
    /// spend that ends no instance leaves no answer to which captured
    /// rates still tick), and — as for every stacking policy —
    /// [`EvUptime::Expected`] and a [`BuffDef::bank`]. In EV mode a
    /// discrete `add_async` buff runs exactly as in Monte Carlo; the
    /// [`EffectDef::RemoveStack`] EV guards apply unchanged.
    AddAsync,
    /// A new instance replaces the incumbent only if its snapshot rate is
    /// STRICTLY higher (PoE2 ignite). It needs a magnitude to compare, so
    /// it requires a `tick_objective` with [`TickObjective::snapshot`] set
    /// — and, being a replacement rather than a stack, a
    /// [`BuffDef::max_stacks`] of `1`. Both are fail-closed compile
    /// errors, never silently-borrowed behavior from another policy.
    ///
    /// A LOSING application is discarded WHOLE: it changes neither the
    /// live instance's rate nor its expiry. A weak reapplication cannot
    /// extend a strong ailment — which is the mechanic's whole point, and
    /// the one place `strongest` differs observably from "replace and
    /// refresh, but keep the higher rate". Worked end to end (rising,
    /// falling, tie, and the `refresh` re-capture contrast) in
    /// `examples/poe2_ignite.rs`.
    Strongest,
}

/// Whether a buff's uptime is tracked as a discrete binary window or, in
/// EV mode, as an expected PROBABILITY of being up — see
/// [`BuffDef::ev_uptime`].
///
/// `Discrete` is the default and rtce's behavior to date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvUptime {
    /// The buff is a binary window: active or not, opened when the EV
    /// accumulator crosses a whole application. The default.
    #[default]
    Discrete,
    /// In EV mode the buff carries a probability `P` of being up, built
    /// from the exact log of its application rolls, instead of a binary
    /// window. Fail-closed constraints apply — see [`BuffDef::ev_uptime`].
    /// MC mode ignores the knob (it still checks the constraints).
    Expected,
}

/// Which `Plan` objective a buff DoT-ticks, and HOW each instance samples
/// that objective's rate.
///
/// Two JSON shapes, both accepted (untagged):
///
/// ```json
/// "tick_objective": "dot_dps"
/// "tick_objective": { "objective": "dot_dps", "snapshot": true }
/// "tick_objective": { "objective": "speed", "per": "frenzy_charges" }
/// "tick_objective": { "objective": "minion_dps",
///                     "sample": { "interval": 1.2, "crit_chance": 0.1, "crit_multiplier": 2.5 } }
/// ```
///
/// The bare string is rtce 0.2.0's form and means `snapshot: false` — so
/// every 0.2.0 config parses and behaves unchanged. An object with
/// `snapshot: false` and no `per` means exactly the same thing as the
/// bare string and SERIALIZES back to it; the object form only carries
/// information when `snapshot` is `true`, `per` names a resource
/// ([`TickObjective::per`]) or `sample` is set ([`TickObjective::sample`]). An unrecognized key inside the object form is
/// rejected rather than ignored (a typo'd `"snapshots": true` silently
/// meaning "live" is precisely the silent wrong answer this crate refuses
/// to give) — with the P8a carve-out that `_`-prefixed keys are the
/// annotation namespace and pass here as at every other nesting level
/// (accepted and dropped; this struct stores no `extra`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(into = "TickObjectiveRepr")]
pub struct TickObjective {
    /// The `Plan` objective whose value is this buff's DoT rate. Must name
    /// an objective of the plan the sim compiles against.
    pub objective: String,
    /// How the rate is sampled while the buff is live:
    ///
    /// - `false` (LIVE, the 0.2.0 behavior) — the objective is
    ///   re-evaluated on every state change and the buff ticks that value
    ///   × its live instance count. A stat or phase change moves the rate
    ///   of every live instance retroactively-from-now.
    /// - `true` (SNAPSHOT) — each instance CAPTURES the objective's value
    ///   at its own application instant and ticks that value unchanged to
    ///   expiry, whatever happens to the state afterwards. The buff's
    ///   total rate is the SUM over live instances, so the stack count is
    ///   already inherent in it and is never multiplied in a second time.
    ///   This is PoE2 ailment semantics, and what
    ///   [`ReapplyPolicy::Strongest`] compares instances by.
    ///
    /// A PROC-applied capture is taken at the application instant against
    /// the live state the instance LANDS ON — before this application's
    /// own effects fold in. So if the buff's own
    /// [`BuffDef::contributions`] feed the objective it ticks, it
    /// SELF-AMPLIFIES on reapplication, one application behind: the first
    /// instance captures the un-buffed rate, the second captures it with
    /// one stack live, and so on. Deliberate, and the same instant
    /// [`BuffDef::duration`] is evaluated at; if you want the first
    /// instance to see itself, it cannot be expressed here. (An
    /// ACTION-applied capture — an [`ActionDef::effects`] entry — reads
    /// the applying CAST's one measured world instead, at that action's
    /// [`Measure`] instant: build and phase together, P8c. The
    /// self-amplification story is the same, one application behind.)
    ///
    /// What each [`ReapplyPolicy`] does with a captured rate differs
    /// sharply — see the variants; `refresh` re-captures unconditionally,
    /// `add_refresh_all` never re-captures, and `strongest` re-captures
    /// only on an improvement.
    pub snapshot: bool,
    /// The resource whose CURRENT AMOUNT multiplies this buff's tick rate
    /// at every instant, if any — "deals X per second per charge held",
    /// or, with a rate of `1`, the resource's amount integrated over the
    /// buff's live time.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): the rate is not scaled, exactly as before this
    /// field existed — a config naming no `per` runs byte-identically.
    ///
    /// # Evaluation instant
    ///
    /// CONTINUOUS. The amount is the one the resource's bare-name sim word
    /// reads (`min(amount + regen × dt, max)`), and the tick integrates
    /// `rate × amount(t)` EXACTLY between state changes: a pool regenerating
    /// toward its cap is piecewise linear, so each span is integrated as
    /// the trapezoid (or trapezoid plus flat run once it reaches the cap),
    /// and a cost or gain is a jump at its instant. The rate itself keeps
    /// its own mode's instants: live (re-evaluated on every state change,
    /// × stacks), snapshot (the instances' captured sum) or EV `expected`
    /// (× `P`); `per` multiplies whichever of those the buff ticks.
    ///
    /// # Interactions
    ///
    /// - Must name a resource of the [`SimDef`] (a compile error with a
    ///   did-you-mean otherwise).
    /// - A resource has no effect on the `Plan` world, so the OBJECTIVE
    ///   still cannot read the amount: `per` scales the objective's value
    ///   linearly. A non-linear dependence on the amount is not
    ///   expressible here.
    /// - Both modes integrate the run's own resource trajectory. In Monte
    ///   Carlo that is the sampled one; in `Mode::Expected` it is the EV
    ///   timeline's (the accumulator-fired gains and costs that EV's
    ///   `when`, `cost` and resource words already read), so EV is exact
    ///   for that timeline and carries its approximations, no more. With
    ///   an EV `expected` buff the reading is `rate × P × amount`.
    /// - It changes only this buff's tick damage (and so the totals and
    ///   `BuffDamage` events): no decision, RNG draw or event order.
    /// - Not combinable with [`TickObjective::sample`] (a compile error):
    ///   a sampled interval's damage would need the amount's integral up
    ///   to each interval boundary, which the pool does not keep.
    pub per: Option<String>,
    /// Monte Carlo sampling of this tick as discrete HITS, one per
    /// [`TickSample::interval`], each rolling its own crit — for a pet or
    /// minion whose damage is a buff's live tick. See [`TickSample`] for
    /// the full semantics.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): the tick is never sampled, in either mode — a
    /// config naming no `sample` runs byte-identically.
    ///
    /// # Evaluation instant
    ///
    /// `Mode::Expected` NEVER reads it: the tick is exactly the unsampled
    /// one, bit for bit, and none of the three fields is evaluated (so an
    /// expression in them that would fail fails only in Monte Carlo). In
    /// Monte Carlo the fields are read on every refold of the tick rate
    /// (the same instants a live rate is re-evaluated at).
    ///
    /// # Interactions
    ///
    /// - `per`: a compile error (see [`TickObjective::per`]).
    /// - `snapshot` and stacks: the interval's hit is the buff's WHOLE
    ///   tick (the live rate × stacks, or the snapshot sum): one roll per
    ///   interval stands for every instance ([`TickSample::count`] splits
    ///   an interval into independent hits, whatever the stack count).
    /// - `ev_uptime: expected`: EV ticks `rate × P` unsampled, as without
    ///   `sample`; Monte Carlo plays the real buff, so it samples it.
    pub sample: Option<TickSample>,
}

/// How Monte Carlo samples a buff's tick ([`TickObjective::sample`]): the
/// tick's damage arrives as one HIT per `interval` seconds of the buff's
/// live time, and each hit rolls its own crit.
///
/// ```json
/// "tick_objective": { "objective": "minion_dps",
///                     "sample": { "interval": "objective.minion_attack_time",
///                                 "crit_chance": "objective.minion_crit",
///                                 "crit_multiplier": 2.5 } }
/// ```
///
/// The objective stays the tick's EXPECTED rate (crits averaged in), and
/// the sampling is a reweighting of it with mean exactly one. With chance
/// `c` and multiplier `m` (a crit deals `m` × a non-crit), each interval
/// draws one uniform `u` and credits the expected damage the live tick
/// accrues over that interval × `w`, where
///
/// ```text
/// w = (u < c ? m : 1) / (1 + c × (m − 1))
/// ```
///
/// `E[w] = ((1 − c) + c × m) / (1 + c × (m − 1)) = 1`, so the Monte Carlo
/// mean equals the unsampled tick BY CONSTRUCTION, stretch by stretch
/// (per phase too), and an objective that already averages its crits as
/// `noncrit × (1 + c(m − 1))` comes out as `noncrit` on a non-crit
/// interval and `m × noncrit` on a crit one.
///
/// With [`TickSample::count`] `n` (default 1) the interval is `n` hits
/// landing together, each an `1 / n` share rolling its own crit: `n`
/// uniforms, and `w` is the mean of their single-hit weights (still mean
/// one, `1 / n` the variance) — several minions attacking in step.
///
/// # Instants and the clock
///
/// - The CLOCK starts when the buff goes up (`0 → 1` instance) with a
///   fresh roll, runs only while it is up, and is discarded when it falls
///   off: a reapplication of a live buff (any policy) or a refold never
///   restarts it.
/// - `interval`, `crit_chance` and `crit_multiplier` are read on every
///   refold of the tick rate (each state change while the buff is up),
///   against the plain effective build, like a proc `chance`. The clock
///   advances in FRACTIONS of an interval, so a mid-interval change of
///   `interval` (an attack-speed buff) finishes the remaining fraction at
///   the new length. A mid-interval change of `c` or `m` reweights the
///   rest of that interval against the SAME `u` (each stretch's weight
///   still has mean one), so a constant chance is one crit-or-not hit
///   per interval.
/// - The damage is credited as the tick accrues it (same flushes, phases
///   and `BuffDamage` events as unsampled), not lumped at the hit: a
///   PARTIAL interval at the horizon or at expiry credits the fraction it
///   accrued with its own roll, which is what keeps the mean exact.
///
/// # Randomness
///
/// Each sampled buff draws from its OWN stream, split from the
/// iteration's generator before the run draws anything (seeded by the
/// generator's state and the buff's index; the parent is not advanced).
/// No tick draw moves any other draw: the rotation's crit masks, proc
/// rolls and every other report field are exactly the unsampled run's,
/// and only this buff's damage (and the totals and phase damage it feeds)
/// changes. One draw per interval (`count` draws with
/// [`TickSample::count`]); a tiny `interval` over a long fight is that
/// many draws.
///
/// A sampled hit fires no proc (`on_crit` sees only casts), raises no
/// event of its own and is not counted anywhere but in the damage.
///
/// # Fail-closed
///
/// At each read, in Monte Carlo: `interval` must be finite and `> 0`,
/// `crit_multiplier` finite and `> 0`, and `crit_chance` finite (it is
/// clamped to `[0, 1]`, as a cast's crit chance is). All three are
/// required; [`TickSample::count`] is optional (default one hit). Unknown
/// non-`_` keys are a parse error.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TickSample {
    /// Seconds of the buff's live time per sampled hit (an attack time).
    pub interval: NumOrExpr,
    /// Each hit's crit chance, clamped to `[0, 1]`.
    pub crit_chance: NumOrExpr,
    /// A crit's damage as a multiple of a non-crit's (`2.5` = +150%).
    pub crit_multiplier: NumOrExpr,
    /// How many INDEPENDENT hits share each interval's damage equally — N
    /// minions attacking together, each rolling its own crit.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): one hit per interval, exactly as before this field
    /// existed. `1` is the same thing, draw for draw: a config naming no
    /// `count`, or `count: 1`, runs byte-identically.
    ///
    /// # Semantics
    ///
    /// Each interval draws `n` uniforms `u₁ … uₙ` from the buff's stream
    /// instead of one, counts the `k` with `uᵢ < c`, and weights the
    /// interval by
    ///
    /// ```text
    /// w = ((n − k) + k × m) / n / (1 + c × (m − 1))
    /// ```
    ///
    /// — the mean of `n` single-hit weights, so `E[w] = 1` still and the
    /// Monte Carlo mean is the unsampled tick's by construction. `k` is
    /// `Binomial(n, c)`, so an interval's variance is `1 / n` of the
    /// single-hit one. With `n = 1` the weight is the single-hit one bit
    /// for bit.
    ///
    /// # Evaluation instant
    ///
    /// Read with the other three fields, at every refold in Monte Carlo
    /// (never in `Mode::Expected`). An interval's uniforms are drawn when
    /// it starts, so a new `count` applies from the NEXT interval — except
    /// when it is read before any of the current interval has run (the
    /// read that follows the clock's start, or an interval that began at
    /// this very instant), where the interval's draws are topped up (or
    /// cut) to it at once. A mid-interval change of `c` or `m` reweights
    /// against the same `n` uniforms.
    ///
    /// # Interactions
    ///
    /// The `n` hits share the buff's ONE stream and its one clock (they
    /// land together, every `interval`); stacks and snapshot instances
    /// are still one roll set per interval for the whole tick. Like a
    /// single sampled hit, none of them fires a proc or is counted.
    ///
    /// # Fail-closed
    ///
    /// Must be finite and a whole number (within `1e-9`) `>= 1`, at most
    /// `10000` (the per-hit roll limit): a positioned error otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<NumOrExpr>,
}

impl<'de> Deserialize<'de> for TickSample {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = TickSample;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "a `{ \"interval\": …, \"crit_chance\": …, \"crit_multiplier\": …, \
                     \"count\": … }` object",
                )
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<TickSample, A::Error> {
                use serde::de::Error as _;
                let mut interval: Option<NumOrExpr> = None;
                let mut crit_chance: Option<NumOrExpr> = None;
                let mut crit_multiplier: Option<NumOrExpr> = None;
                let mut count: Option<NumOrExpr> = None;
                while let Some(key) = map.next_key::<String>()? {
                    let slot = match key.as_str() {
                        "interval" => &mut interval,
                        "crit_chance" => &mut crit_chance,
                        "crit_multiplier" => &mut crit_multiplier,
                        "count" => &mut count,
                        _ if key.starts_with('_') => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                            continue;
                        }
                        _ => {
                            return Err(A::Error::custom(format!(
                                "unknown field `{key}`, expected `interval`, `crit_chance`, \
                                 `crit_multiplier` or `count`"
                            )));
                        }
                    };
                    if slot.is_some() {
                        return Err(A::Error::custom(format!("duplicate field `{key}`")));
                    }
                    *slot = Some(map.next_value()?);
                }
                Ok(TickSample {
                    interval: interval.ok_or_else(|| A::Error::missing_field("interval"))?,
                    crit_chance: crit_chance
                        .ok_or_else(|| A::Error::missing_field("crit_chance"))?,
                    crit_multiplier: crit_multiplier
                        .ok_or_else(|| A::Error::missing_field("crit_multiplier"))?,
                    count,
                })
            }
        }
        d.deserialize_map(V)
    }
}

impl TickObjective {
    /// A LIVE tick objective (`snapshot: false`) — the 0.2.0 semantics,
    /// and what a bare `"name"` in JSON parses to.
    #[must_use]
    pub fn live(objective: impl Into<String>) -> Self {
        TickObjective {
            objective: objective.into(),
            snapshot: false,
            per: None,
            sample: None,
        }
    }

    /// A SNAPSHOT tick objective (`snapshot: true`) — each instance ticks
    /// the rate it captured at its own application.
    #[must_use]
    pub fn snapshot(objective: impl Into<String>) -> Self {
        TickObjective {
            objective: objective.into(),
            snapshot: true,
            per: None,
            sample: None,
        }
    }

    /// This tick objective with its rate multiplied by `resource`'s
    /// current amount — see [`TickObjective::per`].
    #[must_use]
    pub fn per(mut self, resource: impl Into<String>) -> Self {
        self.per = Some(resource.into());
        self
    }

    /// This tick objective sampled as discrete hits in Monte Carlo — see
    /// [`TickObjective::sample`].
    #[must_use]
    pub fn sampled(mut self, sample: TickSample) -> Self {
        self.sample = Some(sample);
        self
    }
}

/// The two JSON shapes [`TickObjective`] SERIALIZES to, as an untagged
/// enum — the serialize-only representation `TickObjective` converts
/// through, so the struct itself stays a plain two-field record
/// everywhere else. (Deserialization is the hand-written visitor below,
/// which replaced 0.3.0's `TickObjectiveObj` + `deny_unknown_fields`
/// machinery in P8a — the crate-wide unknown-key policy that machinery's
/// docs wished for now exists, and this type follows it.)
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum TickObjectiveRepr {
    /// `"dot_dps"` — the 0.2.0 shape, always live.
    Name(String),
    /// `{ "objective": "dot_dps", "snapshot": true }`, with `"per"` when
    /// set (and `snapshot` omitted when `false`).
    Object {
        objective: String,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        snapshot: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        per: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        sample: Option<TickSample>,
    },
}

impl From<TickObjective> for TickObjectiveRepr {
    /// A live objective serializes back to the BARE STRING it most likely
    /// came from, so round-tripping a 0.2.0 config never rewrites its
    /// `tick_objective` into the object form.
    fn from(t: TickObjective) -> Self {
        if t.snapshot || t.per.is_some() || t.sample.is_some() {
            TickObjectiveRepr::Object {
                objective: t.objective,
                snapshot: t.snapshot,
                per: t.per,
                sample: t.sample,
            }
        } else {
            TickObjectiveRepr::Name(t.objective)
        }
    }
}

/// Hand-written (P8a): a bare string is the live 0.2.0 form; a map takes
/// exactly `objective` (required), `snapshot` (default `false`), `per`
/// and `sample` (both default absent), plus
/// `_`-prefixed annotation keys, which are skipped. Any other key is the
/// fail-closed error "unknown field `…`, expected `objective` or
/// `snapshot`" — positioned, instead of serde's untagged "did not match
/// any variant".
impl<'de> Deserialize<'de> for TickObjective {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = TickObjective;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an objective name or `{ \"objective\": …, \"snapshot\": … }` object")
            }
            fn visit_str<E>(self, v: &str) -> Result<TickObjective, E> {
                Ok(TickObjective::live(v))
            }
            fn visit_string<E>(self, v: String) -> Result<TickObjective, E> {
                Ok(TickObjective::live(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<TickObjective, A::Error> {
                use serde::de::Error as _;
                let mut objective: Option<String> = None;
                let mut snapshot: Option<bool> = None;
                let mut per: Option<String> = None;
                let mut sample: Option<TickSample> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "objective" => {
                            if objective.is_some() {
                                return Err(A::Error::duplicate_field("objective"));
                            }
                            objective = Some(map.next_value()?);
                        }
                        "snapshot" => {
                            if snapshot.is_some() {
                                return Err(A::Error::duplicate_field("snapshot"));
                            }
                            snapshot = Some(map.next_value()?);
                        }
                        "per" => {
                            if per.is_some() {
                                return Err(A::Error::duplicate_field("per"));
                            }
                            per = Some(map.next_value()?);
                        }
                        "sample" => {
                            if sample.is_some() {
                                return Err(A::Error::duplicate_field("sample"));
                            }
                            sample = Some(map.next_value()?);
                        }
                        _ if key.starts_with('_') => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                        }
                        _ => {
                            return Err(A::Error::custom(format!(
                                "unknown field `{key}`, expected `objective`, `snapshot`, `per` or `sample`"
                            )));
                        }
                    }
                }
                let objective = objective.ok_or_else(|| A::Error::missing_field("objective"))?;
                Ok(TickObjective {
                    objective,
                    snapshot: snapshot.unwrap_or(false),
                    per,
                    sample,
                })
            }
        }
        d.deserialize_any(V)
    }
}

/// One buff/debuff: a timed window that, while active, contributes to
/// buckets, drives condition values, and/or accrues a DoT objective.
///
/// A buff is internally an INSTANCE LIST (P7c): every application pushes,
/// refreshes, or replaces an instance per [`BuffDef::on_reapply`], and the
/// live instance count is the buff's stack count (under
/// [`ReapplyPolicy::AddAsync`], the instance count minus the stacks spent
/// without ending a window). What that count scales, and what it
/// deliberately does NOT:
///
/// - **`contributions`** — each contribution's VALUE is multiplied by the
///   stack count. In a `summed_group` bucket 3 stacks of `+10` fold as
///   `+30`; in a `product` bucket they fold as `×(1 + 30/100)`, NOT
///   `×(1 + 10/100)³`. A per-stack effect is written once, at its
///   per-stack magnitude.
/// - **`conditions`** — driven at their FULL configured value while at
///   least one instance is live, and never scaled by the stack count. A
///   condition is an uptime fraction (`vulnerable = 1.0`), not a
///   quantity, so "3 stacks of vulnerable" has no meaning; the precedence
///   rule (an active buff wins over the scenario's static uptime) is
///   unchanged from 0.2.0.
/// - **`tick_objective`** — a LIVE one ticks at its re-evaluated rate
///   multiplied by the stack count; a SNAPSHOT one ticks the SUM of the
///   rates its instances captured at their own applications, where the
///   count is already inherent in the sum. See [`TickObjective`].
/// - **`buff.<name>`** — `1` while ANY instance is live (never the count;
///   `stacks.<name>` is the count). **`buff_remaining.<name>`** — the
///   LONGEST remaining window across live instances, which under
///   [`ReapplyPolicy::AddIndependent`] is the newest instance's, not the
///   one that expires next.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuffDef {
    /// Seconds this buff lasts once applied (refresh-on-reapply resets
    /// the remaining duration back to this value).
    ///
    /// Literal or expression. An expression is evaluated AT EACH
    /// APPLICATION and SNAPSHOTTED onto the window it starts (or
    /// refreshes): a stat/phase change afterwards never retroactively
    /// lengthens or shortens a window already in flight — the NEXT
    /// application re-evaluates and gets the new value. Must be finite and
    /// `>= 0` — see [`NumOrExpr`].
    ///
    /// It reads the LIVE state at that instant, which differs between the
    /// two application paths — deliberately, and this buff's own effects
    /// are never un-folded to hide the difference:
    ///
    /// - **First application** (this buff not currently active):
    ///   `buff.<self>` is `0`, `buff_remaining.<self>` is `0`, and a
    ///   condition this buff drives reads its non-buff value.
    /// - **Refresh** (this buff already active): the outgoing window is
    ///   still in force, so `buff.<self>` is `1`, a condition this buff
    ///   drives reads its BUFF-DRIVEN value, and `buff_remaining.<self>`
    ///   is the time left on the window being REPLACED.
    ///
    /// The refresh reading is what makes pandemic-style refreshes
    /// expressible as data — `"min(12, buff_remaining.x + 8)"` extends by
    /// 8s up to a 12s cap. Bucket CONTRIBUTIONS are invisible on both
    /// paths: buckets are not in the sim symbol space at all.
    ///
    /// NB: the reserved sim symbol `duration` is the SCENARIO's total
    /// length in seconds, not this field. An expression here that names
    /// `duration` reads the fight length.
    pub duration: NumOrExpr,
    /// Bucket contributions active while this buff is up, folded into the
    /// effective build alongside the base `BuildState`'s own.
    #[serde(default)]
    pub contributions: Vec<Contribution>,
    /// Condition name → value while this buff is active. Per the spec's
    /// precedence rule, an active buff driving a condition WINS over the
    /// scenario's static uptime for that condition; the static uptime
    /// applies again once the buff expires.
    ///
    /// # Two buffs driving one condition
    ///
    /// The winner is the one whose NAME sorts first, and that is the whole
    /// rule — there is no "strongest wins", no "most recently applied
    /// wins", and no summing. Buffs are compiled in name-sorted order and
    /// the executor takes the first live match in that order, so a config
    /// with `chill` and `frost` both driving `slowed` reports `chill`'s
    /// value whenever both are up, and **renaming a buff can change the
    /// number**. Pinned by
    /// `two_buffs_driving_one_condition_resolve_by_buff_name_order`.
    ///
    /// Prefer not to arrange it: give each buff its own condition, or
    /// drive the shared one from a single buff. If you do rely on it, the
    /// dependence on naming is worth a comment in your own config.
    ///
    /// # Range
    ///
    /// A condition is an uptime FRACTION. Values outside `[0, 1]` are
    /// clamped where they fold (by `Plan`) and, since 0.3.0, where they
    /// are REPORTED (see [`crate::sim::SimReport::condition_uptime`]), so
    /// `1.0` and `5.0` behave identically. Not rejected at compile time —
    /// but nothing is gained by writing more than `1.0`.
    #[serde(default)]
    pub conditions: BTreeMap<String, f64>,
    /// The `Plan` objective this buff DoT-ticks, if any: while it is
    /// active, that objective's value × active-seconds accrues into the
    /// sim's damage total.
    ///
    /// Written either as a bare objective name (LIVE — the rate is
    /// re-evaluated on every state change and multiplied by the STACK
    /// COUNT) or as `{ "objective": …, "snapshot": true }` (each instance
    /// ticks the rate it captured at its own application, and the buff's
    /// rate is the SUM over instances). See [`TickObjective`].
    #[serde(default)]
    pub tick_objective: Option<TickObjective>,
    /// How many instances may be live at once. `0` means UNBOUNDED (a
    /// poison stream that only expiry ever trims). Defaults to `1`, which
    /// with the default [`ReapplyPolicy::Refresh`] is exactly rtce
    /// 0.2.0's binary buff — so every 0.2.0 config keeps its behavior
    /// without naming either field.
    ///
    /// `refresh` keeps exactly one instance by definition, so a
    /// `max_stacks` other than `1` alongside it is a fail-closed compile
    /// error rather than a silently-ignored number.
    #[serde(default = "default_max_stacks")]
    pub max_stacks: u32,
    /// What an application does when this buff is already active — see
    /// [`ReapplyPolicy`]. Defaults to [`ReapplyPolicy::Refresh`].
    #[serde(default)]
    pub on_reapply: ReapplyPolicy,
    /// How EV mode tracks this buff's uptime — see [`EvUptime`]. Defaults
    /// to [`EvUptime::Discrete`]: the binary window every earlier release
    /// builds, so absent means unchanged.
    ///
    /// With [`EvUptime::Expected`], EV mode keeps a probability `P` that
    /// the buff is up (from the exact log of its application rolls)
    /// instead of a binary window, which removes the accumulator's
    /// whole-application artifact for high-uptime procs. MC mode IGNORES
    /// the knob — it realizes real windows either way — but every
    /// constraint below is still checked, so a config valid in one mode is
    /// valid in both.
    ///
    /// # Evaluation instant
    ///
    /// `q` — the probability that the application happens at least once
    /// during one cast event — is taken at each roll, the same instant the
    /// accumulator adds its mass; the duration `D` is evaluated at that
    /// application exactly as [`BuffDef::duration`] documents today.
    ///
    /// # What reads `P`
    ///
    /// | Reader | `discrete` (binary active) | `expected` |
    /// |---|---|---|
    /// | condition `c = v` | `v` while active, else static uptime | `P·v + (1 − P)·static` |
    /// | contribution value | `value × stacks` (1) | `value × P` |
    /// | live `tick_objective` | `rate × stacks` | `rate × P` |
    /// | `BuffReport.uptime` | ∫active / duration | ∫P / duration |
    /// | `BuffReport.avg_stacks` | ∫stacks / duration | ∫P / duration (max one stack) |
    /// | `condition_uptime` | ∫value | ∫(blended value) |
    /// | `applications` count | discrete applications | number of rolls |
    ///
    /// The condition row is the expectation of the precedence rule (an
    /// active buff wins, else the static uptime), assuming the roll
    /// outcome is independent of the static uptime. The contribution row
    /// scales linearly, which is exact for one buff by linearity of
    /// expectation. Note the LINEARIZATION: a `Plan` objective is not
    /// linear in a buff's value, so feeding it `P·value` is the
    /// expectation of the INPUT, not of the objective; the same
    /// reading `stacks` scaling and EV-averaged conditions already use.
    ///
    /// # Constraints (fail closed at `sim::compile`, naming this buff)
    ///
    /// An `expected` buff must:
    ///
    /// 1. have [`ReapplyPolicy::Refresh`] and `max_stacks: 1` — stacking
    ///    needs a distribution over stack counts, not one `P`;
    /// 2. have no SNAPSHOT [`BuffDef::tick_objective`] (a live one is
    ///    fine);
    /// 3. not be applied by any proc with `icd > 0` — gated rolls are not
    ///    independent;
    /// 4. not be applied by a free cast (an action reached through a
    ///    proc's `cast_action`) — apply it from the proc directly;
    /// 5. not be read as `buff.<name>`, `buff_remaining.<name>` or
    ///    `stacks.<name>` by ANY sim expression (a probability read as a
    ///    boolean would silently diverge from MC);
    /// 6. not drive a condition that any sim expression reads (under EV
    ///    that condition is a blend, e.g. 0.96, so `recently >= 1` would
    ///    never fire where MC fires 96% of the time). `objective.<name>`
    ///    reads stay legal;
    /// 7. not share a driven condition with any other buff — the
    ///    name-order precedence rule has no exact fractional form.
    /// 8. not gate one of its own [`Contribution::condition`]s on a
    ///    condition it drives in [`BuffDef::conditions`] — under EV that
    ///    gate reads the blend, so the contribution would count
    ///    `P × blend` where MC counts `P × v` (shape (ii) below).
    ///
    /// A proc applying an `expected` buff alongside other effects stays
    /// legal: its other effects keep firing discretely.
    ///
    /// # When `P` is exact
    ///
    /// `P` is exact only when the applying procs' `q` (their `chance`,
    /// and the crit chance it conditions on) and the duration `D` do NOT
    /// depend on this buff's own state. Two shapes break that:
    ///
    /// - (i) the buff feeds its own applying proc: it contributes to
    ///   something that feeds that proc's crit chance, `chance` or `D`
    ///   (e.g. "on crit, gain X: +crit chance"), or an applying proc's
    ///   `chance` / `D` reads an `objective.<name>` that depends on it.
    ///   MC's rolls are then positively correlated with the buff being
    ///   up, and EV's `P` is a mean-field approximation (likely slightly
    ///   high). This is NOT rejected — detecting it needs a
    ///   `Plan`-dependency analysis (ROADMAP open debt).
    /// - (ii) a contribution gated on a condition the buff itself drives:
    ///   rejected at compile (constraint 8).
    ///
    /// # Differences from `discrete` worth knowing
    ///
    /// - `D` is evaluated at EVERY considered cast (each roll's weight
    ///   needs its end time), including casts on which discrete EV would
    ///   not fire. A duration expression that errors can therefore
    ///   surface under `expected` where `discrete` never hits it.
    /// - The condition blend `P·v + (1 − P)·static` reaches the `Plan`
    ///   UNCLAMPED, while `condition_uptime` reports the value clamped to
    ///   `[0, 1]` — the same split active buffs already have.
    /// - Expected buffs' contributions fold AFTER the active buffs', not
    ///   in buff-index order, so a `sum` bucket shared with an active
    ///   buff can differ from discrete by a ULP.
    #[serde(default)]
    pub ev_uptime: EvUptime,
    /// A damage BANK this buff pays out over its window, if any — a
    /// rolling DoT such as WoW's Ignite. Default `None`: an ordinary buff.
    ///
    /// Every damaging landing deposits its value of [`BankDef::objective`]
    /// (see there for the evaluation instant); the bank then pays itself
    /// out in equal-share ticks every [`BankDef::period`] seconds until
    /// the window closes. See [`BankDef`] for the tick rule, how a deposit
    /// moves the window, and the constraints (`sim::compile` rejects a
    /// bank on a buff that stacks, ticks a `tick_objective`, or is applied
    /// or removed by an effect; a run in EV mode fails closed).
    #[serde(default)]
    pub bank: Option<BankDef>,
    /// Damage GATHERED while this buff is up and dealt as one lump when
    /// it ends — SimulationCraft's Execution Sentence (20% of the damage
    /// dealt to the target in its 10 s, as one hit at the end), or, with
    /// [`GatherDef::each`], echoed hit by hit as it is dealt (Shadow
    /// Blades). Default `None`: an ordinary buff. See [`GatherDef`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gather: Option<GatherDef>,
    /// Discrete periodic TICKS while this buff is up, if any — a WoW DoT
    /// whose every tick is a hit (it crits, procs, and makes resources),
    /// or a guardian whose every attack is a tick. Default `None`: no
    /// ticks, exactly as before this field existed.
    ///
    /// Each tick free-casts [`PeriodicDef::action`]; see [`PeriodicDef`]
    /// for the clock, the evaluation instants, the partial last tick and
    /// the constraints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub periodic: Option<PeriodicDef>,
    /// An action free-cast when this buff ENDS: its last instance
    /// expires, or is removed ([`EffectDef::RemoveBuff`], or
    /// [`EffectDef::RemoveStack`] / [`EffectDef::RemoveInstance`] taking
    /// the last one). SimulationCraft's Breath of Sindragosa (two runes
    /// when it ends, however far Killing Machine extended it) and
    /// Enduring Strength (strength when Pillar of Frost ends).
    ///
    /// # Default
    ///
    /// Absent: nothing happens when the buff ends, as before this field.
    ///
    /// # Evaluation instant
    ///
    /// The end's instant, after the end is one state change (a periodic
    /// buff's partial last tick and a gather's payout come first): the
    /// action's `gain`, `damage.stats` and effects read the buff DOWN.
    /// It is a free cast, as a periodic tick's (gains, damage and its own
    /// effects; no cost, cooldown or GCD; hit procs only with
    /// [`ActionDef::free_cast_procs`]), traced as triggered by this buff.
    ///
    /// # Interactions
    ///
    /// - Not an end: a reapplication (a refresh, or a stack added), an
    ///   instance evicted or removed while others stay up, an
    ///   [`EffectDef::ExtendBuff`], or the fight's horizon.
    /// - Fails closed at `sim::compile`, naming the buff: an unknown or
    ///   segmented action, an `ev_uptime: expected` buff (it has no
    ///   window to end), and a CYCLE of expire actions ending buffs
    ///   (this buff's action ends a buff whose action ends ... this
    ///   buff), which could end and re-end at one instant. An action ends
    ///   a buff through its own effects or, with
    ///   [`ActionDef::free_cast_procs`], through the effects of the hit
    ///   procs that consider it and of the actions those procs free-cast
    ///   at once (`cast_action`, a `delayed_cast` with `after: 0`); a
    ///   [`EffectDef::Spend`] of a pool counts as ending every buff whose
    ///   [`BuffDef::ends_when_empty`] names it.
    /// - A bank buff ([`BuffDef::bank`]) ends on its window's last tick:
    ///   the tick pays, the buff expires, the bank's `tick_action` (if
    ///   any) is cast, then this action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_action: Option<String>,
    /// A resource whose emptying ENDS this buff: the instant a cost
    /// ([`ActionDef::cost`], paid at cast start) or a [`EffectDef::Spend`]
    /// leaves that pool at `0` or below while the buff is up, the buff is
    /// removed as [`EffectDef::RemoveBuff`] removes it (its
    /// [`BuffDef::expire_action`] runs). SimulationCraft's Void
    /// Metamorphosis, which ends when its Fury drain reaches zero.
    ///
    /// - Only a cost or a spend ends it. A pool already empty when the
    ///   buff is applied leaves it up until the next one: a positive
    ///   spend that finds it empty takes nothing and ends it (a spend of
    ///   `0` does not); regen never lowers a pool, so it never ends one.
    /// - A cost ends it after the cost is paid and the cast's cooldown
    ///   and GCD are armed, before its `on_start` procs roll.
    /// - Which buffs end is settled from the pools right after the
    ///   payment, before any expire action runs: when one cast empties
    ///   two pools, an expire action refilling the second does not save
    ///   its buffs, and a buff an expire action applies on an emptied
    ///   pool stays up.
    /// - An expire action that spends a pool this buff ends on is an
    ///   expire cycle (see [`BuffDef::expire_action`]).
    /// - Fails closed at `sim::compile`, naming the buff: an unknown
    ///   resource, a pool of discrete units
    ///   ([`ResourceDef::units`]: a unit pool is spent unit by unit), and
    ///   an `ev_uptime: expected` buff (it has no window to end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_when_empty: Option<String>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this buff (the
    /// misspelled `tick_objectiv` that 0.3.0 silently read as "no DoT"
    /// is exactly what this catches).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl BuffDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "duration",
        "contributions",
        "conditions",
        "tick_objective",
        "max_stacks",
        "on_reapply",
        "gather",
        "ev_uptime",
        "bank",
        "periodic",
        "expire_action",
        "ends_when_empty",
    ];
}

/// `1` — one live instance, the 0.2.0 binary buff (see
/// [`BuffDef::max_stacks`]). A free function because `#[serde(default)]`
/// on an integer field would otherwise mean `0`, which this field spells
/// "unbounded".
fn default_max_stacks() -> u32 {
    1
}

/// `max_stacks: 1`, `on_reapply: refresh` — the 0.2.0 binary buff, matching
/// what serde fills in for a config that names neither field. Hand-written
/// rather than derived precisely because a derived `u32` default would be
/// `0` ("unbounded").
impl Default for BuffDef {
    fn default() -> Self {
        BuffDef {
            duration: NumOrExpr::default(),
            contributions: Vec::new(),
            conditions: BTreeMap::new(),
            tick_objective: None,
            max_stacks: default_max_stacks(),
            on_reapply: ReapplyPolicy::default(),
            ev_uptime: EvUptime::default(),
            bank: None,
            gather: None,
            periodic: None,
            expire_action: None,
            ends_when_empty: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Discrete periodic ticks on a buff ([`BuffDef::periodic`]): while the
/// buff is up, every `period` seconds it free-casts `action`, exactly as
/// a proc's `cast_action` does (the action's `gain`, damage and own
/// `effects`; no cost, cooldown, GCD or rotation slot), and with
/// [`ActionDef::free_cast_procs`] the tick's damage rolls its own crit and
/// the action's hit procs — WoW's DoT ticks, which crit, proc and make
/// Soul Shards one by one. The rotation decides after each tick.
///
/// ```json
/// "agony": { "duration": 18, "on_reapply": "refresh",
///            "periodic": { "action": "agony_tick",
///                          "period": "1.6 / (1 + haste)", "partial": true } }
/// ```
///
/// # Default
///
/// None: `action` and `period` are required; `partial` defaults to
/// `false`.
///
/// # The clock and evaluation instants
///
/// - The clock STARTS when the buff goes up (no live instance → one): the
///   first tick is one `period` later, `period` evaluated at that
///   instant, after the application (so it sees the buff up).
/// - At each tick the action is free-cast first; then, if the buff is
///   still up, `period` is evaluated again against the world the tick
///   left and the next tick is scheduled that far ahead. A tick in flight
///   is never rescaled: a haste change moves the tick AFTER the pending
///   one (a swing timer, by contrast, rescales its pending swing).
/// - A REAPPLICATION of a live buff (any [`ReapplyPolicy`], a refresh, a
///   new stack) leaves the clock alone: only the window moves.
/// - The clock STOPS when the window closes (its last instance expires or
///   is removed); a pending tick then does nothing. The next application
///   starts a fresh clock.
/// - `period` is an expression over stats, conditions and sim state, like
///   a swing's; it must evaluate finite and `> 0` (a run error naming the
///   buff and the instant otherwise).
///
/// # The partial last tick
///
/// With `partial: true`, when the window closes by EXPIRY the buff ticks
/// once more at that instant, before it falls off (its own tick still
/// sees it up), with the damage scaled by the share of a period elapsed
/// since the last tick (or since the clock started): `(now − last) /
/// period`, the period being the one the pending tick was scheduled
/// with. A share of `0` (the expiry coincides with a tick that already
/// landed) casts nothing. The share scales the free cast's damage, its
/// bank deposits and the hits the trace reports; its `gain`, effects and
/// procs are the tick's own, unscaled. A REMOVAL
/// ([`EffectDef::RemoveBuff`], [`EffectDef::RemoveStack`] of the last
/// instance) never ticks: only an expiry does. A tick landing exactly at
/// the expiry instant comes first when its event was scheduled first
/// (and the share is then `0`), else the partial tick takes a full share
/// and the stale tick does nothing — either way one full tick.
///
/// # Interactions
///
/// - `action` must exist and be unsegmented (a compile error otherwise);
///   the rotation may cast it too. Its `casts.<action>` counts ticks.
/// - Not on a [`BuffDef::bank`] buff, nor on an `ev_uptime: expected`
///   one (both compile errors): neither has instance windows to tick
///   through.
/// - In EV ([`crate::sim::Mode::Expected`]) ticks run on the one
///   deterministic timeline as unsampled free casts; an action with
///   `free_cast_procs` fails closed there, as any free cast of it does.
/// - If a partial tick's own effects re-apply the buff, the window does
///   not close and the clock keeps its pending tick.
/// - Trace: each tick is a free cast whose `triggered_by` is the buff's
///   name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeriodicDef {
    /// The action free-cast at each tick.
    pub action: String,
    /// Seconds from one tick to the next (see the type docs).
    pub period: NumOrExpr,
    /// Whether an expiry pays a partial last tick (see the type docs).
    #[serde(default)]
    pub partial: bool,
    /// With [`PeriodicDef::partial`], the expiry's tick is a WHOLE tick,
    /// not a share: a SimulationCraft channel whose ticks slow mid-way
    /// still ticks at its fixed end, at full damage. The rest of
    /// `partial`'s rules stand: only an expiry ticks, a tick already
    /// landed at that instant (a share of 0) means none, and with
    /// [`PeriodicDef::per_instance`] each instance's expiry.
    ///
    /// # Default
    ///
    /// `false`: the share-scaled tick.
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`: setting it without `partial`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_tick_full: bool,
    /// One clock PER INSTANCE instead of one per buff: every instance of
    /// an `add_independent` buff ticks on its own clock, a summoned pet
    /// each of whose attacks is a tick, several alive at once.
    ///
    /// # Default
    ///
    /// `false`: one clock per buff (see the type docs), unchanged.
    ///
    /// # Evaluation instants
    ///
    /// Each instance's clock starts at ITS application (first tick one
    /// `period` later, `period` read then, with the instance up), runs
    /// on its own (`period` read again after each of its ticks) and stops
    /// when that instance ends: expiry, [`EffectDef::RemoveStack`],
    /// [`EffectDef::RemoveBuff`], or eviction at `max_stacks`. With
    /// `partial`, each instance's EXPIRY pays its own partial last tick,
    /// `(now − its last tick) / its period`, while it is still up; a
    /// removal or an eviction pays none.
    ///
    /// # Interactions
    ///
    /// Requires `on_reapply: "add_independent"` (a compile error
    /// otherwise): only that policy gives each application its own
    /// window. Every other rule of the type docs applies per instance.
    #[serde(default)]
    pub per_instance: bool,
    /// Seconds from a clock's start to its FIRST tick, when that differs
    /// from the period: a summoned pet whose first attack comes sooner
    /// (or later) than its swing, a guardian that waits before its first
    /// spell.
    ///
    /// # Default
    ///
    /// Absent: the first tick is one `period` in, unchanged.
    ///
    /// # Evaluation instant
    ///
    /// Read once, when the clock starts (with the buff — or, with
    /// `per_instance`, the instance — already up), like the first
    /// `period`; every later tick is one `period` after the one before.
    /// It must be finite and `>= 0` (a run error naming the buff and the
    /// instant otherwise). `0` ticks at the start instant, after the
    /// application's transaction, as a `delayed_cast` with `after: 0`
    /// does.
    ///
    /// # Interactions
    ///
    /// - With `partial`, an expiry before the first tick pays the share
    ///   of the FIRST interval elapsed, `(now − start) / first`: the
    ///   pending tick's interval, as the type docs say.
    /// - A reapplication that keeps a shared clock running does not
    ///   restart it, so `first` applies only to a clock's start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<NumOrExpr>,
    /// A per-instance clock's TICK BUDGET: its instance ends at its
    /// `ticks`-th tick, right after the tick's free cast. A summoned pet
    /// that casts a fixed number of times and leaves (SimulationCraft's
    /// Wild Imp: six Fel Firebolts, dismissed at the sixth).
    ///
    /// # Default
    ///
    /// Absent: no budget; an instance ticks until its window closes, as
    /// before this field.
    ///
    /// # Evaluation instant
    ///
    /// A literal, checked at `sim::compile`. Each instance counts its own
    /// ticks from its application; at the `ticks`-th, the tick's action
    /// (or [`PeriodicDef::last_action`]) is free-cast, then the instance
    /// ends as an [`EffectDef::RemoveInstance`] of it would: one state
    /// change, no partial tick (the window did not expire), and on the
    /// buff's last instance its end ([`BuffDef::expire_action`]).
    ///
    /// # Interactions
    ///
    /// - Requires `per_instance` and is at least `1` (compile errors
    ///   naming the buff otherwise).
    /// - An instance whose window closes first (expiry, removal,
    ///   eviction) ends then, as before: an expiry pays its `partial`
    ///   tick, which does not count toward the budget.
    /// - If the last tick's own effects end the instance, nothing more
    ///   happens to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticks: Option<u32>,
    /// The action a budgeted instance's LAST tick free-casts in place of
    /// [`PeriodicDef::action`] (the Wild Imp's sixth bolt, which also
    /// rolls its Demonic Core as it leaves).
    ///
    /// # Default
    ///
    /// Absent: the last tick casts `action` like the others.
    ///
    /// # Evaluation instant
    ///
    /// Resolved at `sim::compile`; cast at the `ticks`-th tick, before
    /// the instance ends (so it reads the instance up).
    ///
    /// # Interactions
    ///
    /// Requires [`PeriodicDef::ticks`]; must name an unsegmented action
    /// (compile errors naming the buff otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
    /// Each tick PAYS its action's `cost`, and a tick that cannot pay
    /// waits for it: a pet on its own global cooldown that spends energy
    /// (SimulationCraft's ghoul claws once a second while it has 40
    /// energy, else the moment it does).
    ///
    /// # Default
    ///
    /// `false`: ticks are free casts, their action's `cost` unread.
    ///
    /// # Evaluation instants
    ///
    /// At a tick the cost is evaluated and checked as a rotation decision
    /// checks it:
    ///
    /// - **Payable now:** it is spent (traced `Cost`, before the tick's
    ///   cast starts), a pool it empties ends its
    ///   [`BuffDef::ends_when_empty`] buffs as a cast's cost does, the
    ///   action is free-cast (even if that ended this buff), and the next
    ///   tick is one `period` from now, as for any tick. `spent.<resource>`
    ///   stays the last rotation cast's.
    /// - **Payable later** (linear regen reaches it at `t`): nothing is
    ///   cast; the same tick is rescheduled at `t` on the same clock, and
    ///   checked again then. A regen change in between does not move it
    ///   (a player's resource wake works the same way). When it fires the
    ///   clock restarts from that instant.
    /// - **Never payable** (short with no regen, or over the cap):
    ///   nothing is cast and the clock tries again one `period` on.
    ///
    /// # Interactions
    ///
    /// - A waiting tick belongs to its clock: if the window closes first,
    ///   it does nothing.
    /// - A tick waiting for regen is checked again at once whenever its
    ///   cost's resource GAINS (an action's `gain`): a refill lets it pay
    ///   without waiting out the regen. A never-payable tick still waits
    ///   its period.
    /// - [`PeriodicDef::paid_min`] makes a tick wait for more than its
    ///   cost.
    /// - `first` and `period` keep their meaning: the first CHECK is
    ///   `first` in.
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`, naming the buff: an action with no `cost`, and
    /// `paid` with `partial` or `per_instance`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paid: bool,
    /// With [`PeriodicDef::paid`], the least the cost's resource must
    /// hold for a tick to pay: the tick still spends only its cost. A pet
    /// that pools (SimulationCraft's ghoul claws only at 70 energy outside
    /// Dark Transformation, spending 40).
    ///
    /// # Default
    ///
    /// Absent: the cost itself.
    ///
    /// # Evaluation instant
    ///
    /// An expression with a proc `chance`'s symbols, read at each check
    /// of a tick (the first, each wake, each gain re-check): the tick pays
    /// once the resource holds `max(cost, paid_min)`, and otherwise waits
    /// for regen to reach that, as `paid` says. A change to its value
    /// alone (a buff) does not move a waiting tick; its next check reads
    /// the new value. It must evaluate finite and `>= 0` (a run error
    /// naming the buff and the instant otherwise).
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`, naming the buff: without `paid`, and on an
    /// action whose cost is not exactly one resource (a non-unit pool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_min: Option<NumOrExpr>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this buff.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl PeriodicDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "action",
        "period",
        "partial",
        "per_instance",
        "first",
        "ticks",
        "last_action",
        "last_tick_full",
        "paid",
        "paid_min",
    ];
}

/// A rolling damage bank on a buff ([`BuffDef::bank`]): hits deposit
/// into it, and it pays itself out in ticks — WoW's Ignite, where each
/// spell hit adds a share of its damage to one DoT that keeps rolling.
///
/// ```json
/// "ignite": { "duration": 9, "bank": { "objective": "ignite", "period": 1 } }
/// ```
///
/// # Deposits
///
/// Every DAMAGING landing (a cast's completion, or a segment's) deposits
/// `objective × hits` — the bank objective's value from the SAME `Plan`
/// evaluation that produced the landing's damage: the same build (stat
/// overlay and live buffs), the same phase and, in Monte Carlo, the SAME
/// sampled events (a crit that doubled the hit doubles its deposit). With
/// per-hit sampling ([`ProcRolls::PerHit`]) it is the sum over the hits'
/// own draws. The deposit lands at that instant, after the landing's
/// damage is credited and before its effects and proc rolls; a
/// travelling cast ([`ActionDef::travel`]) deposits at its landing, like
/// its damage, not at its impact — unless the bank sets
/// [`BankDef::impact_scale`], which moves that deposit to the impact.
///
/// A FREE cast (a proc's `cast_action` or `delayed_cast`) deals its
/// EXPECTED damage, not a sample, and deposits the same way: `hits ×` the
/// objective's expected value.
///
/// A deposit of `0` does nothing (so an action opts out by making the
/// objective `0`, e.g. through a stat overlay). A negative or non-finite
/// deposit fails closed, naming the buff and action.
///
/// # The window and the ticks
///
/// - **First deposit** (the buff down): the buff is applied, its tick
///   clock starts NOW, and the window closes at `now + duration`
///   ([`BuffDef::duration`], evaluated at each deposit like any
///   application). Ticks fall at `now + k × period`, k = 1, 2, …
/// - **Later deposits** (the buff up): the amount is added to the bank
///   and the window is pushed out to the first tick instant at or after
///   `now + duration` — the tick clock never moves, so the window always
///   ends ON a tick. A deposit never shortens the window.
/// - **Each tick** pays `bank / n`, `n` being the ticks left including
///   this one (the window's last tick instant is the n-th), and takes it
///   out of the bank. Between deposits every tick is therefore equal. The
///   payout is credited to this buff's [`crate::sim::BuffReport::damage`]
///   and to the totals, raw: no `Plan` evaluation runs at a tick, so
///   nothing that changes after a deposit touches it. The last tick
///   empties the bank and ends the buff (traced as `Expired`).
/// - **The horizon**: a tick after the simulation's end never happens,
///   so whatever is still banked then is simply not dealt.
///
/// A window whose `duration` is shorter than one `period` still pays at
/// its first tick (`now + period`): the window is rounded UP to the grid.
///
/// # Reading the bank
///
/// `bank.<buff>` (any sim expression) is what the bank holds now: banked
/// and not yet paid out, `0` while the buff is down — WoW's Burnout,
/// which deals a share of what Ignite has left. Only the default window
/// has it; with [`BankWindow::Dot`] the name is unknown (a compile
/// error). When a rotation rule reads it, each payout that changes the
/// balance asks the rotation to decide (as a `tick_action` does). The
/// name may not clash with a stat, condition or resource of that literal
/// name (a compile error naming both).
///
/// That is the default window, [`BankWindow::Grid`]. With
/// [`BankDef::window`] `"dot"` the bank instead behaves as a hasted
/// SimulationCraft DoT whose reapplication rolls what is left into the
/// new one (Retribution's Expurgation): see [`BankWindow::Dot`] for its
/// window, tick and payout rules, which replace the three bullets above.
///
/// # Constraints (fail closed at `sim::compile`, naming the buff)
///
/// A bank buff must:
///
/// 1. keep `max_stacks: 1` and `on_reapply: refresh` (one bank, one
///    window);
/// 2. have no `tick_objective` (one payout rule per buff);
/// 3. not be applied, removed or stack-removed by any effect — deposits
///    are its only application;
/// 4. name a `Plan` objective, with a finite `period > 0` — a literal,
///    unless the window is [`BankWindow::Dot`] (see [`BankDef::period`]);
/// 5. live in a `Plan` with at most one `branched` stage (a deposit
///    replays its hit's sampled events, exact only then).
///
/// Banks are Monte Carlo only: `sim::run` in EV mode fails closed on a
/// SimDef with one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BankDef {
    /// The `Plan` objective each damaging landing deposits (× its hits).
    /// Required; must name an objective of the `Plan`.
    pub objective: String,
    /// Seconds between ticks. Required.
    ///
    /// # Default window ([`BankWindow::Grid`])
    ///
    /// A finite literal `> 0`; an expression is a compile error naming
    /// the buff (the grid's tick instants are `anchor + k × period`, so
    /// the period cannot move).
    ///
    /// # With [`BankWindow::Dot`]
    ///
    /// A literal or an expression with a proc `chance`'s symbols and
    /// legality (`"3 / (1 + stacks.haste)"`), compiled at `sim::compile`
    /// (a parse or name error is a compile error naming the buff). It is
    /// evaluated against the live world:
    ///
    /// 1. at every deposit (after the landing's damage is credited, the
    ///    same instant as the deposit's `duration`): a fresh window's
    ///    first tick is one period from then, and a later deposit
    ///    divides the rolled amount over ticks of this period;
    /// 2. at every full tick, after it pays: the next tick is one
    ///    period (read then) later.
    ///
    /// A tick already scheduled is never moved by a later change of the
    /// value (SimulationCraft's DoT clock: haste gained mid-tick speeds
    /// up the tick after it). The value must be finite and `> 0`, else a
    /// run error naming the buff and the instant. A literal is checked
    /// at compile, as for the grid.
    ///
    /// Before this field took an expression it was an `f64`; a literal
    /// deserializes exactly as before.
    pub period: NumOrExpr,
    /// How a deposit moves the window and how the ticks pay: see
    /// [`BankWindow`].
    ///
    /// # Default
    ///
    /// [`BankWindow::Grid`] (`"grid"`): the rules in the type docs — the
    /// behavior before this field existed, byte-identical.
    ///
    /// # Interactions
    ///
    /// - `period`: an expression needs `"dot"` (above).
    /// - [`BankDef::tick_scale`]: scales what each tick credits, the
    ///   partial last tick of a `"dot"` window included (after its share
    ///   is taken).
    /// - [`BankDef::impact_scale`]: moves the deposit's instant; the
    ///   window rule then applies from that instant, for either window.
    /// - [`BankDef::tick_action`]: cast after every tick, the partial
    ///   last tick of a `"dot"` window included.
    #[serde(default, skip_serializing_if = "BankWindow::is_grid")]
    pub window: BankWindow,
    /// Moves a TRAVELLING cast's deposit into this bank from its landing
    /// to its IMPACT, rescaled by how this expression changed in
    /// between: SimulationCraft's Ignite, whose deposit is the hit's
    /// damage as computed at the cast but whose mastery is read as the
    /// projectile hits (`"1 + stacks.mastery_buff"`-style).
    ///
    /// # Default
    ///
    /// Absent: every deposit is made at its landing, unscaled — the
    /// behavior before this field existed, byte-identical.
    ///
    /// # Evaluation instant
    ///
    /// An expression with a proc `chance`'s symbols and legality (buffs,
    /// stacks, resources, `casts.*`, objectives…), compiled at
    /// `sim::compile` (a parse or name error is a compile error naming
    /// the buff). For a cast with `travel > 0` it is evaluated TWICE:
    ///
    /// 1. at the landing, in the deposit's own step (after the landing's
    ///    damage is credited, before its effects): the deposit amount
    ///    is computed there exactly as without this field, and the
    ///    value `s_land` must be finite and `> 0`;
    /// 2. at the impact ([`ActionDef::travel`] seconds later), against
    ///    the live world: the value `s_impact` must be finite. The bank
    ///    then receives `amount × s_impact / s_land` — at the START of
    ///    the impact's handling, before its hit procs roll (the Ignite
    ///    is triggered as the projectile hits, then procs). A negative
    ///    result fails closed like any negative deposit; `0` deposits
    ///    nothing. The window and tick rules then apply from the impact
    ///    instant, as for any deposit made then.
    ///
    /// Either failed check is a run error naming the buff and action.
    ///
    /// # Interactions
    ///
    /// - Only a travelling rotation cast is affected. A cast with no
    ///   `travel` (or `travel: 0`) and a proc-fired free cast (which
    ///   never travels) deposit at their landing, unscaled, and the
    ///   expression is never evaluated for them.
    /// - An impact past the horizon never happens, so neither does its
    ///   deposit (the amount is simply not banked); one exactly AT the
    ///   horizon deposits.
    /// - Per bank: other banks without it still deposit at the landing.
    ///   Several deposits waiting for one impact are made in buff order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact_scale: Option<String>,
    /// Scales each TICK's payout by this expression read at the tick:
    /// SimulationCraft's residual DoTs (Burning Blades), whose banked
    /// amount is fixed at the deposit but whose tick multipliers (a
    /// buff that doubles a percent bonus, say) are read as each tick
    /// lands. Written `"tick_scale": "(1 + 0.05 * stacks.exergy)"`.
    ///
    /// # Default
    ///
    /// Absent: every tick pays its share of the bank unscaled — the
    /// behavior before this field existed, byte-identical.
    ///
    /// # Evaluation instant
    ///
    /// An expression with a proc `chance`'s symbols and legality,
    /// compiled at `sim::compile` (a parse or name error is a compile
    /// error naming the buff). Evaluated at each tick, against the live
    /// world at that instant, after the tick's share is taken out of the
    /// bank: the tick credits `share × value` (to this buff's damage,
    /// the totals, any gathering buff and the trace). The value must be
    /// finite and `>= 0` (else a run error naming the buff and the
    /// tick's time); `0` deals nothing that tick.
    ///
    /// # Interactions
    ///
    /// - The bank drains exactly as without it: `bank / n` a tick. Only
    ///   the credited amount changes, so a tick never pays out what a
    ///   later tick was owed.
    /// - Deposits are unaffected; with [`BankDef::impact_scale`] the
    ///   deposit is rescaled at the impact and then each tick again by
    ///   this.
    /// - A tick past the horizon never happens, so it is never
    ///   evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_scale: Option<String>,
    /// An action free-cast at each of this bank's ticks: SimulationCraft's
    /// residual bleeds (Master Marksman), whose every tick is a damage
    /// event that triggers on-damage effects (Blood Fletching's extra
    /// hit). Written `"tick_action": "mm_tick"`.
    ///
    /// # Default
    ///
    /// Absent: a tick only pays its share, as before this field existed
    /// (byte-identical).
    ///
    /// # Evaluation instant
    ///
    /// After the tick is settled: its payout credited and traced, and
    /// either the next tick scheduled or, on the window's last tick, the
    /// buff ended. The action is then free-cast as a periodic tick's is
    /// ([`PeriodicDef`]): its `gain`, damage and own effects against the
    /// live world, and its hit procs only with
    /// [`ActionDef::free_cast_procs`]. Its trace `triggered_by` names
    /// this buff, and the rotation decides after it.
    ///
    /// # Interactions
    ///
    /// - A damaging tick action deposits like any free cast (into this
    ///   bank too); on the last tick that opens a fresh window, since the
    ///   old one has closed. A bank whose own ticks should not feed it
    ///   gives the action a zero deposit.
    /// - A tick past the horizon never happens, so neither does its cast.
    /// - The action must exist and be unsegmented (a compile error naming
    ///   the buff otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_action: Option<String>,
    /// Unknown keys, collected for the fail-closed walk (see [`SimDef`]'s
    /// "Unknown keys").
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl BankDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "objective",
        "period",
        "window",
        "impact_scale",
        "tick_scale",
        "tick_action",
    ];
}

/// How a [`BankDef`] deposit moves its window and how its ticks pay
/// ([`BankDef::window`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BankWindow {
    /// WoW's Ignite (the default): one tick clock from the first deposit
    /// at a fixed literal `period`, a deposit pushing the window to the
    /// first tick at or after `now + duration`, each tick paying
    /// `bank / ticks left` — the rules in [`BankDef`]'s type docs.
    #[default]
    Grid,
    /// SimulationCraft's rolling hasted DoT, measured black box on
    /// Retribution's Expurgation (spell 383346): every reapplication
    /// rolls the damage its old ticks had left into the new one, whose
    /// ticks share it with the new application's own.
    ///
    /// The bank is a DoT with a per-tick amount `A`, the instant of its
    /// last tick (or application) `last`, the period `p` its pending
    /// tick was scheduled with (that tick falls at `t_p = last + p`) and
    /// a window end `end`. "The ticks left" up to an end `e` under a
    /// period `q` after the pending tick count
    ///
    /// ```text
    /// units(e, q) = 1 + (e − t_p) / q      if t_p ≤ e (the pending tick is whole)
    ///             = (e − last) / p         otherwise (it is the partial last one)
    /// ```
    ///
    /// With `P` the [`BankDef::period`] and `D` the
    /// [`BuffDef::duration`], both read at the deposit, and `V` the
    /// deposit:
    ///
    /// - **First deposit** (the buff down): `last = now`, `p = P`,
    ///   `end = now + D`, and `A = V / units(end, P)` (which is
    ///   `V × P / D`: `V` is `D` seconds' worth of ticks).
    /// - **Later deposit** (the buff up): what the old ticks had left is
    ///   `R = A × units(end, p)` (the old schedule, the pending period
    ///   throughout). The window becomes `t_p + D` when the pending tick
    ///   is whole, else `now + D` (SimulationCraft: 6.86 + 9 = 15.86
    ///   after a refresh at 5.72 with a whole tick pending at 6.86, but
    ///   8.24 + 9 = 17.24 when the pending tick was the partial last
    ///   one). Then `A = (R + V) / units(new end, P)`. The pending tick
    ///   keeps its instant (a partial last tick pending at the old end
    ///   moves to `t_p`, or to the new end if that is sooner).
    /// - **Each tick** at `t_p ≤ end` pays `A`; a tick AT the end (within
    ///   1e-9 s) is the last. Otherwise the next tick is scheduled at
    ///   `t + P` (`P` read now), or at `end` if that is sooner, where the
    ///   partial last tick pays `A × (end − last) / p` and ends the buff
    ///   (traced as `Expired`). A tick instant at or past the end, or
    ///   within 1e-9 s short of it (summed periods: ten of 1.2 from 0
    ///   reach 11.999999999999998), is scheduled AT the end exactly, so
    ///   the last tick orders against an event at the end (a phase
    ///   boundary) as an on-time tick does. `A` is fixed between deposits, so a
    ///   period that changes after a deposit changes how much the window
    ///   pays in all (faster ticks fit more of them before the end), as a
    ///   SimulationCraft DoT's do.
    /// - **The horizon**: as for the grid, a tick after the simulation's
    ///   end never happens.
    ///
    /// The payout is credited as the grid's is (raw, to this buff's
    /// damage and the totals, × [`BankDef::tick_scale`] if set); the
    /// `BuffDamage` trace's `since` is the previous tick's instant (or
    /// the application's).
    ///
    /// `D` must be finite and `> 0` at every deposit (a run error naming
    /// the buff otherwise: a window of no length has no ticks to share).
    /// A period read at a deposit or a tick that does not move the next
    /// tick past now (positive, but too small for the timestamp's
    /// precision: `2 + 5.55e-17 == 2`) is a run error naming the buff and
    /// the instant, since the tick would repeat at that instant forever.
    Dot,
}

impl BankWindow {
    /// Whether this is the default, [`BankWindow::Grid`] (serde's skip
    /// test, so a default window serializes as before the field existed).
    pub fn is_grid(&self) -> bool {
        *self == BankWindow::Grid
    }
}

/// A buff that gathers damage ([`BuffDef::gather`]): while it is up,
/// every damage credit the run makes — an action's landing (rotation,
/// free, delayed or swing cast), a `tick_objective`'s ticks, a bank's
/// ticks, another gather's payout — is added to its sum, unless its
/// source is in [`GatherDef::exclude`]; when it ends, `fraction × sum` is
/// credited to this buff's damage (and the totals) as one payout. With
/// [`GatherDef::each`] every credit is instead echoed at once
/// (`fraction × credit`) and nothing is left for the end.
///
/// ```json
/// "sentence": { "duration": 10, "gather": { "fraction": 0.2,
///                                           "exclude": ["melee"] } }
/// ```
///
/// # Instants
///
/// - **Gathering** starts when the buff goes up (`0 → 1` instance) with
///   an empty sum and runs while it is up. A credit counts when it is
///   made while the buff is up: an action's damage at its landing (so a
///   cast whose own effects apply the buff does not gather its own
///   damage — its damage is measured first), a tick's damage as it
///   accrues (every state change flushes ticks first, so a tick span is
///   always wholly inside or wholly outside the window).
/// - **The payout** is made the instant the buff ends — its expiry
///   (unless [`GatherDef::expiry_discards`]), a `remove_buff`, or the
///   last `remove_stack` — after the ticks are
///   flushed up to that instant: `fraction × sum`, credited raw (no
///   `Plan` evaluation, no crit, no proc roll), traced as a
///   `BuffDamage` event. A buff still up at the fight's horizon never
///   pays out. A reapplication while up (`refresh`) keeps gathering into
///   the same sum.
///
/// # Constraints (fail closed at `sim::compile`, naming the buff)
///
/// `max_stacks: 1` with `on_reapply: refresh` (one window, one sum); no
/// `tick_objective` and no `bank` (one payout rule per buff); not
/// `ev_uptime: expected`; `fraction` finite and `>= 0`; every `exclude`
/// entry an action or buff of the [`SimDef`]. Both modes run it: in
/// `Mode::Expected` the sum is of expected damage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatherDef {
    /// The share of the gathered damage paid out. Required; a finite
    /// literal `>= 0`.
    pub fraction: f64,
    /// Actions and buffs whose damage this buff does not gather (a
    /// physical auto attack, for a holy-only gather). Default empty:
    /// every source counts. Each name must be an action or a buff
    /// (a buff names its ticks and its own payout).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Pay every credit at once instead of one lump at the end. Default
    /// `false`. With `true`, each credit the window gathers is echoed the
    /// instant it is made: `fraction × credit`, credited raw to this buff
    /// (and the totals) and traced as its own `BuffDamage`, so nothing is
    /// left to pay when the buff ends and a window still up at the
    /// horizon has already paid for everything it saw. An echo is not a
    /// credit: no gather (lump or `each`) sums it, so echoes never feed
    /// each other. SimulationCraft's residual actions (Shadow Blades'
    /// and Goremaw's Bite's).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub each: bool,
    /// Whether a window that RUNS OUT pays nothing: its sum is dropped,
    /// and only an explicit end (`remove_buff`, the last `remove_stack`, a
    /// pool running empty) pays. Default `false`: every end pays. Read at
    /// the expiry instant; a refresh while up still keeps the sum. With
    /// [`GatherDef::each`], which leaves nothing for the end, it is a
    /// compile error. SimulationCraft's Cryogenic Chamber: the damage
    /// waits 30 s for Remorseless Winter and is lost if none comes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expiry_discards: bool,
    /// Unknown keys, collected for the fail-closed walk (see [`SimDef`]'s
    /// "Unknown keys").
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl GatherDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] =
        &["fraction", "exclude", "each", "expiry_discards"];
}

/// One swing timer ([`SimDef::swings`]): a melee auto-attack's repeating
/// clock. Every `period` seconds from `start` it free-casts `action`,
/// exactly as a proc's `cast_action` does (the action's `gain`, damage
/// and own `effects`; no cost, cooldown, GCD or rotation slot), and with
/// [`ActionDef::free_cast_procs`] it rolls the action's hit procs. The
/// rotation decides after each swing.
///
/// # Default
///
/// None: `action` and `period` are required, `start` defaults to `0`.
///
/// # Evaluation instant
///
/// - `start`: a bare literal, read at `sim::compile` (finite and `>= 0`,
///   else a compile error). The first swing lands at `start` (with
///   [`SwingDef::delay_first`], one period later).
/// - `period`: an expression over stats, conditions and sim state, like
///   [`ActionDef::cooldown`]. Evaluated right after each swing's free cast
///   (so a buff that swing applied counts) to schedule the next, and
///   again after every queue event and every rotation decision: when its
///   value has changed, the time left to the next swing is RESCALED by
///   `new / old`, so a haste gain mid-swing brings the swing in, as the
///   game does. It must be finite and `> 0` whenever evaluated, else a
///   run error naming the swing and the instant.
///
/// # Interactions
///
/// - A swing is a free cast: [`crate::sim::SimEventKind::CastStarted`]
///   names the swing as `triggered_by`, so a swing may not share a
///   proc's name (a compile error). `on_cast` and `on_start` procs never
///   roll for it; its hit procs roll only with `free_cast_procs` (Monte
///   Carlo), under that flag's rules.
/// - The clock never pauses: a cast, a channel or the GCD does not hold
///   it back.
/// - A swing lands in the rest class under [`EventOrder::CompletionsFirst`]
///   (like a delayed free cast). One past the horizon never happens; one
///   exactly at it lands.
/// - The action must exist and be unsegmented (a compile error otherwise);
///   the rotation may cast it too.
/// - With [`SwingDef::buff`] the clock runs only while that buff is up
///   (a summoned pet's melee): see the field.
/// - With [`SwingDef::replace`] another attack takes a swing's place at
///   a chance: see the field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwingDef {
    /// The action free-cast at each swing.
    pub action: String,
    /// Seconds from one swing to the next (see the type docs).
    pub period: NumOrExpr,
    /// Seconds from the fight's start to the first swing (with
    /// [`SwingDef::buff`]: from the buff going up).
    #[serde(default)]
    pub start: f64,
    /// The buff that gates this swing: a summoned pet's melee, which
    /// starts at the summon and stops when the pet despawns.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): the swing runs from the fight's start to its end,
    /// exactly as before this field existed — a config naming no `buff`
    /// runs byte-identically.
    ///
    /// # Evaluation instant
    ///
    /// The buff is checked after every queue event and every rotation
    /// decision, the pull's included (where a period change rescales),
    /// and as a [`SwingHold::Push`] cast starts, so a buff applied
    /// earlier in that cast's own decision has its first swing pushed:
    ///
    /// - When it is found UP and the swing idle, the clock starts: the
    ///   first swing lands `start` seconds later (`start: 0` lands at
    ///   that instant, after the event that applied the buff).
    /// - When it is found DOWN, a pending swing is cancelled and the
    ///   swing goes idle. The next time the buff goes up starts a fresh
    ///   clock.
    /// - A swing due at the very instant the buff falls does not land:
    ///   at its landing the buff must still have an instance expiring
    ///   AFTER now.
    ///
    /// # Interactions
    ///
    /// - A reapplication of the live buff (any [`ReapplyPolicy`]) keeps
    ///   the running clock: only a fall to zero instances stops it. The
    ///   stack count is not read: one clock per swing, however many
    ///   instances (several overlapping summons of one kind take one
    ///   buff and one swing each).
    /// - The period rescales exactly as an ungated swing's while running;
    ///   the first swing after `start` never rescales.
    /// - Must name a buff of the [`SimDef`] (a compile error with a
    ///   did-you-mean otherwise), and not an `ev_uptime: expected` one,
    ///   which is never discretely up (a compile error).
    /// - `Mode::Expected` gates the same way: a discrete buff is up or
    ///   down there too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<String>,
    /// Another attack that takes a swing's place at a chance:
    /// SimulationCraft's Dual Threat (30% of a Windwalker's auto attacks
    /// kick instead).
    ///
    /// # Default
    ///
    /// ABSENT (`None`): every swing free-casts [`SwingDef::action`],
    /// exactly as before this field existed — a config naming none runs
    /// byte-identically (it draws nothing).
    ///
    /// # Evaluation instant
    ///
    /// At each swing's landing, before anything is cast: the chance is
    /// evaluated against the live world (it must be finite and in
    /// `[0, 1]`, else a run error naming the swing and the instant) and
    /// rolled on the swing's own random stream. On a success the swing
    /// free-casts [`SwingReplace::action`] INSTEAD of its own action
    /// (exclusively: one of the two, never both or neither); the next
    /// swing is scheduled as usual.
    ///
    /// # Interactions
    ///
    /// - The replacement is a free cast triggered by the swing, under the
    ///   same rules as the swing's own action: its `gain`, damage and
    ///   effects, and its hit procs with
    ///   [`ActionDef::free_cast_procs`].
    /// - It must name an action of the [`SimDef`] (a compile error with a
    ///   did-you-mean otherwise) that is unsegmented (a compile error).
    /// - Monte Carlo only: `Mode::Expected` refuses a swing with a
    ///   replacement, naming it.
    /// - The roll has its own random stream per swing, so adding a
    ///   replacement leaves every other draw of the run unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<SwingReplace>,
    /// Whether this swing ignores every cast's [`ActionDef::swing_hold`]:
    /// SimulationCraft holds a player's own auto attacks around its
    /// casts, but not its pet's (a Survival Hunter's pet keeps biting
    /// through Boomstick).
    ///
    /// # Default
    ///
    /// ABSENT (`false`): the swing is held like every other, exactly as
    /// before this field existed.
    ///
    /// # Evaluation instant
    ///
    /// Read at `sim::compile`. With `true`, a `push` cast leaves this
    /// swing's pending landing where it was, and a `skip` channel in
    /// flight does not stop it landing.
    ///
    /// # Interactions
    ///
    /// - Only the holds are ignored: [`SwingDef::buff`] still gates the
    ///   swing, and its period still rescales.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore_hold: bool,
    /// Whether the clock's start waits one period before the first
    /// swing: SimulationCraft's auto attack in every fight after its
    /// first (a black-box finding: Retribution's first Crusading Strike
    /// lands at 1.705 s, one hasted swing after the pull, not at 0).
    ///
    /// # Default
    ///
    /// ABSENT (`false`): the first swing lands AT `start`, exactly as
    /// before this field existed.
    ///
    /// # Evaluation instant
    ///
    /// Read at `sim::compile`. With `true`, at `start` nothing is cast:
    /// the period is evaluated then and the first swing is pending one
    /// period later. That pending swing is an ordinary one: it RESCALES
    /// with the period (a haste gain before it lands brings it in), and
    /// every swing after it follows the usual rules.
    ///
    /// # Interactions
    ///
    /// - The start casts nothing, so it rolls no [`SwingDef::replace`]
    ///   and no proc, and it is no rotation decision point (the first
    ///   decision it brings is at the first swing).
    /// - Not with [`SwingDef::buff`] (a compile error naming the swing):
    ///   a gated clock restarts at every buff-up, which this does not
    ///   model.
    /// - The holds still apply: a `push` cast moves the pending start or
    ///   first swing like any other pending swing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delay_first: bool,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this swing.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SwingDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "action",
        "period",
        "start",
        "buff",
        "replace",
        "ignore_hold",
        "delay_first",
    ];
}

/// The payload of [`SwingDef::replace`]: which attack takes the swing's
/// place, and how often.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwingReplace {
    /// The action free-cast instead of the swing's own.
    pub action: String,
    /// The chance, in `[0, 1]`, that a swing is replaced; an expression
    /// over stats, conditions and sim state, read at each swing.
    pub chance: NumOrExpr,
}

/// What event a [`ProcDef`] rolls its chance against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// Rolls once per cast, at the cast's FIRST landing (its completion,
    /// for an unsegmented action; segment 0's landing for a segmented
    /// one, [`ActionDef::segments`]) — not at cast start (that is
    /// [`Trigger::OnStart`]), and a cast cut off before its first
    /// landing never rolls it. Always
    /// cast-shaped: a cast is one event whatever its hit count or
    /// segment count, so [`ProcRolls`] does not change this trigger's
    /// roll count (see [`ProcRolls`]'s scope section).
    OnCast,
    /// Rolls once per completing cast of a DAMAGING action BY DEFAULT —
    /// not once per hit — and once per MEASURED HIT under
    /// [`ProcRolls::PerHit`] (P8e).
    ///
    /// The default is easy to misread from the name: an action whose
    /// `damage.stats` sets `hits_per_use: 5` puts five hits' worth of
    /// damage into the total but presents this trigger with exactly ONE
    /// roll — weight `1.0` in [`crate::sim::Mode::Expected`], one RNG
    /// draw in [`crate::sim::Mode::MonteCarlo`]. Pinned by
    /// `on_hit_rolls_once_per_cast_not_once_per_hit`. A lucky-hit-style
    /// proc that should scale with a multi-hit skill says so in CONFIG:
    /// `rolls: "per_hit"` on the proc, or `defaults.proc_rolls` for the
    /// whole package — [`ProcRolls`] is the canonical statement of the
    /// per-hit semantics (EV accumulation per hit, one Bernoulli draw
    /// per hit, the ICD-at-one-instant rule).
    ///
    /// An action with no `damage` presents no roll at all, under either
    /// policy.
    OnHit,
    /// Rolls once per completing cast of a damaging action by default —
    /// per measured hit under [`ProcRolls::PerHit`], exactly as
    /// [`Trigger::OnHit`] — weighted by the probability the cast crit
    /// ([`crate::sim::Mode::Expected`]; under `per_hit` the weight
    /// applies per hit; under a resolved `per_hit`
    /// [`ActionDef::crit_rolls`] with events and `n != 1` hits the EV
    /// weight is instead `1 − (1 − p)^n` for a `per_cast` proc, and one
    /// accumulation of `1 − (1 − q)^n`, `q = chance × p`, for a
    /// `per_hit` proc with `icd > 0`) or gated on whether the sampled branch actually
    /// crit ([`crate::sim::Mode::MonteCarlo`]). The MC mask is ONE per
    /// cast — the cast's simultaneous hits share it — unless the action's
    /// resolved [`ActionDef::crit_rolls`] is `per_hit`, in which case
    /// each hit samples its own: a `per_cast` proc then qualifies when
    /// ANY hit crit, a `per_hit` proc rolls once per crit hit.
    OnCrit,
    /// The complement of [`Trigger::OnCrit`]: rolls once per completing
    /// cast of a damaging action by default — per measured hit under
    /// [`ProcRolls::PerHit`] — in the same proc batch, immediately AFTER
    /// the `OnCrit` roll (cast-complete order: `on_cast`, `on_hit`,
    /// `on_crit`, `on_non_crit`).
    ///
    /// - **Evaluation instant:** the cast's completion, exactly as
    ///   `OnCrit` (under `measure: "cast_start"` it reads the same
    ///   snapshot).
    /// - **EV weight:** `1 − crit_chance` per roll
    ///   ([`crate::sim::Mode::Expected`]); under `per_hit` the weight
    ///   applies per hit. With no `"crit"` event in the game def the crit
    ///   chance is 0, so every damaging hit qualifies (weight 1.0).
    ///   Under a resolved `per_hit` [`ActionDef::crit_rolls`] (events,
    ///   `n != 1`) the weight is instead `1 − p^n` for a `per_cast` proc,
    ///   and one accumulation of `1 − (1 − q)^n`, `q = chance × (1 − p)`,
    ///   for a `per_hit` proc with `icd > 0`.
    /// - **MC:** qualifies when the cast's sampled branch mask has the
    ///   crit bit CLEAR — the same single draw `OnCrit` gates on, so the
    ///   two triggers are exact complements per cast. Under a resolved
    ///   [`ActionDef::crit_rolls`] of `per_hit` the complement is per
    ///   hit: a `per_cast` proc qualifies when ANY hit did not crit, a
    ///   `per_hit` proc rolls once per non-crit hit.
    /// - **Interactions:** `rolls`, `icd` and `actions` behave identically
    ///   to `OnCrit` (chance evaluated once per proc per cast; ICD is a
    ///   hard gate). A utility cast (no damage) and a proc-fired free
    ///   cast present no roll.
    /// - **Default:** none; the trigger must be named explicitly.
    OnNonCrit,
    /// Rolls once per ROTATION cast, when it STARTS — before anything
    /// else of that cast happens, so what it applies is visible to the
    /// cast's own damage. SimulationCraft's Fired Up: granted as a Hot
    /// Streak Pyroblast consumes Hot Streak, and already raising that
    /// same Pyroblast's damage (an [`Trigger::OnCast`] proc applies it
    /// only after the landing's damage).
    ///
    /// - **Default:** none; the trigger must be named explicitly.
    /// - **Evaluation instant:** the cast's start, right AFTER it is
    ///   committed — `cost` and `cooldown` (and `gcd`) evaluated in the
    ///   pre-payment world, the cost paid, the cooldown and GCD armed,
    ///   `CastStarted` traced — and BEFORE the cast's `cast_time` is
    ///   evaluated, its segment 0 starts, its `cast_start` snapshot
    ///   ([`Measure::CastStart`]) is captured, or (an instant cast) its
    ///   landing is measured. So a fire's buffs are seen by the cast's
    ///   `cast_time`, its `cast_start` snapshot, its instant landing's
    ///   damage, and — for a cast with a cast time — every decision and
    ///   expression read during the cast. `chance`, `seen` and the ICD
    ///   gate read the live world of that instant: `casts.<action>` has
    ///   not yet counted this cast (it counts at the first landing).
    /// - **Interactions:** cast-shaped like `OnCast`: one roll per cast
    ///   whatever its hits or segments ([`ProcRolls`] does not change
    ///   it), damage-less actions qualify, EV weight `1` per cast. The
    ///   `actions` filter and `icd` behave as for every trigger. An
    ///   in-cast action ([`Rule::while_casting`]) and a player-cancel
    ///   replacement are rotation casts and roll it; a proc-fired FREE
    ///   cast (`cast_action`, `delayed_cast`) rolls no procs, so never
    ///   this one. A cast cut off before it lands has still rolled it.
    ///   Trace: its `ProcFired` follows the cast's `CastStarted`, under
    ///   that cast's id.
    OnStart,
}

/// One effect of an action completing or a proc firing. Externally tagged:
/// `{ "apply_buff": "shock" }` / `{ "cast_action": "comet" }` /
/// `{ "remove_buff": "shock" }` / `{ "remove_stack": "shock" }` /
/// `{ "delayed_cast": { "action": "comet", "after": 2.0 } }` /
/// `{ "extend_buff": { "buff": "shock", "by": 0.3 } }`.
///
/// `#[non_exhaustive]`, for [`crate::sim::CompiledEffect`]'s reason: a
/// later phase adding a third effect kind must land on BOTH enums, so
/// leaving this one exhaustive would make that a breaking change anyway
/// and defeat the compiled side's allowance. (Contrast [`NumOrExpr`],
/// which is deliberately NOT marked: "number or expression" is a closed
/// set by construction; an effect vocabulary is not — the ROADMAP's
/// combo-chains entry already sketches growth.) Variants stay freely
/// constructible downstream; only an exhaustive `match` needs a wildcard
/// arm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EffectDef {
    /// One application of the named buff (through its `on_reapply` policy).
    ApplyBuff(String),
    /// Free-cast the named action (gains + damage + its OWN ApplyBuff
    /// effects; no cost, no cooldown, no proc rolls — the P7d free-cast
    /// rules).
    CastAction(String),
    /// Free-cast the named action [`DelayedCast::after`] seconds from
    /// NOW — a projectile's travel, a meteor's fall — under the same
    /// free-cast rules as [`EffectDef::CastAction`], at the instant it
    /// lands.
    ///
    /// # Default
    ///
    /// None; the entry names its action and its delay explicitly.
    ///
    /// # Evaluation instant
    ///
    /// The delay is a bare literal, read at `sim::compile`. The free
    /// cast runs at the firing instant + `after`, as its own event
    /// (ordered with the rest class under
    /// [`EventOrder::CompletionsFirst`], and by scheduling order among
    /// coincident events otherwise): its `gain`, `damage.stats` and own
    /// effects all read the LIVE world at the landing, not the world
    /// that fired it — a buff gained or lost in between counts. A
    /// landing after the fight horizon never happens; one AT the horizon
    /// lands (the horizon drain).
    ///
    /// # Interactions
    ///
    /// - PROC-only, like [`EffectDef::CastAction`] (the same recursion
    ///   reason): a compile error on an action or a segment.
    /// - The target must exist and be unsegmented, as for
    ///   [`EffectDef::CastAction`]; it bumps `casts.<action>` at the
    ///   landing, not at the firing.
    /// - `after: 0` lands at the firing instant but AFTER the firing
    ///   transaction (the rest of the proc's effects, the cast's other
    ///   procs and the next decision) — unlike `cast_action`, which runs
    ///   inside it.
    /// - Each firing schedules its own landing: several in flight at once
    ///   land independently, in firing order when coincident.
    /// - The free cast rolls no procs and its damage is EV/branch-blended
    ///   in both modes, exactly as [`EffectDef::CastAction`]'s.
    DelayedCast(DelayedCast),
    /// End every live instance of the named buff NOW — a consumed charge,
    /// a spent proc (Pyroblast spending Hot Streak), a state a later event
    /// clears.
    ///
    /// # Default
    ///
    /// None; an entry names its buff explicitly. Removing a buff that is
    /// not up is a no-op.
    ///
    /// # Evaluation instant
    ///
    /// Where the effect sits in its list, like every effect: an action's
    /// (or segment's) effects run at its landing AFTER the landing is
    /// measured and its damage credited, so a cast that consumes a buff
    /// still benefits from it; a proc's effects run when it fires. The
    /// removal is one state change: uptime, stacks, conditions and a
    /// live `tick_objective` all close at this instant, and the removed
    /// window's pending expiry goes stale.
    ///
    /// # Interactions
    ///
    /// - **`Mode::Expected`** (EV): a removal by an action or a segment is
    ///   deterministic, so EV and Monte Carlo agree exactly. A removal
    ///   by a PROC (directly, or through the free cast a proc's
    ///   `cast_action` runs) fires on EV's averaged proc schedule, the
    ///   same approximation EV already makes for proc applications. When
    ///   any sim expression READS that buff (`buff.`, `buff_remaining.`,
    ///   `stacks.`, or a condition it drives), the rotation would branch
    ///   on a state one deterministic timeline cannot represent, so
    ///   [`crate::sim::run`] fails closed in EV and names Monte Carlo as
    ///   the mode to use. `sim::compile` accepts the config, since
    ///   Monte Carlo runs it exactly.
    /// - **`ev_uptime: expected`** buffs cannot be removed (a compile
    ///   error in both modes): a removal has no defined meaning on the
    ///   roll log yet. Open debt (ROADMAP).
    /// - **Snapshot DoTs** end with their instances: the removed
    ///   instances tick nothing after this instant.
    RemoveBuff(String),
    /// End ONE live instance of the named buff NOW — the one that would
    /// expire first (the earliest applied, on a tie) — a stacked proc
    /// spent one stack at a time. (Under `on_reapply: "add_async"` it
    /// spends a stack and ends no instance; see Interactions.)
    ///
    /// # Default
    ///
    /// None; an entry names its buff explicitly. On a buff that is not up
    /// it is a no-op; on its last instance it ends the buff exactly as
    /// [`EffectDef::RemoveBuff`] does.
    ///
    /// # Evaluation instant
    ///
    /// Where the effect sits in its list, as for
    /// [`EffectDef::RemoveBuff`]: one state change at that instant
    /// (stacks, a live `tick_objective`, and uptime when it was the last
    /// instance); the remaining instances keep their own expiries.
    ///
    /// # Interactions
    ///
    /// - Every [`EffectDef::RemoveBuff`] rule applies: EV fails closed when
    ///   a proc removes a stack of a buff a sim expression reads, and an
    ///   `ev_uptime: expected` buff cannot lose one (a compile error).
    /// - Under `on_reapply: "add_refresh_all"` every instance shares one
    ///   expiry, so this is a plain stack decrement; under
    ///   `"add_independent"` it ends the oldest window.
    /// - Under `"add_async"` it ends NO window: it spends one stack
    ///   (`spent += 1`, live count `instances − spent`), every timer
    ///   keeps running, and an instance's later expiry still drops the
    ///   count by one. On the last live stack it ends the buff whole —
    ///   all remaining timers cleared, `spent` reset — exactly as
    ///   [`EffectDef::RemoveBuff`] does. See
    ///   [`ReapplyPolicy::AddAsync`].
    /// - A snapshot DoT's removed instance ticks nothing after this
    ///   instant; the others tick on.
    RemoveStack(String),
    /// End ONE chosen live instance of an `add_independent` buff NOW,
    /// picked by its [`RemoveInstance::rank`] in expiry order: `1` the
    /// one that would expire first (exactly [`EffectDef::RemoveStack`]),
    /// `2` the second, … ; `-1` the one that would expire last, `-2` the
    /// one before it, … (ties in application order). SimulationCraft's
    /// pet dismissals that skip pets (Army of the Dead dismissing every
    /// other live lesser ghoul) need this.
    ///
    /// # Default
    ///
    /// None; the entry names its buff and rank explicitly. A rank past
    /// the live instances (or a buff that is not up) is a no-op; on the
    /// last instance it ends the buff exactly as
    /// [`EffectDef::RemoveBuff`] does.
    ///
    /// # Evaluation instant
    ///
    /// Where the effect sits in its list, as for
    /// [`EffectDef::RemoveStack`]: the rank is read against the instances
    /// live at that instant, so two entries in one list see the first's
    /// removal. One state change; the others keep their own expiries,
    /// and a per-instance periodic clock (see `PeriodicDef::per_instance`)
    /// stops with its instance.
    ///
    /// # Interactions
    ///
    /// - Every [`EffectDef::RemoveStack`] rule applies (EV's proc-removal
    ///   guard, no `ev_uptime: expected` target).
    /// - Fail-closed at compile unless the buff is
    ///   `on_reapply: "add_independent"`: under a shared expiry or spent
    ///   async stacks no instance has a rank of its own. `rank: 0` is a
    ///   compile error too.
    RemoveInstance(RemoveInstance),
    /// Push every live instance of a buff's expiry out by
    /// [`ExtendBuff::by`] seconds NOW, without reapplying it — a DoT that
    /// a later hit lengthens (SimulationCraft's Endless Gleam: each
    /// Final Verdict adds 0.3 s to a live Dawnlight).
    ///
    /// # Default
    ///
    /// None; the entry names its buff and its extension explicitly. On a
    /// buff that is not up it is a no-op (nothing to extend; it does NOT
    /// apply the buff).
    ///
    /// # Evaluation instant
    ///
    /// Where the effect sits in its list, like every effect (an action's
    /// or segment's effects run at its landing, after its damage; a
    /// proc's when it fires). One state change at that instant: every
    /// instance's expiry moves by the same amount, so the stack count, a
    /// live or snapshot `tick_objective`'s rate, conditions and
    /// contributions are all unchanged — only how long they last, and so
    /// what `buff_remaining.<buff>` reads from then on. A `tick_objective`
    /// keeps ticking at its rate through the added time; a sampled tick's
    /// clock (see [`TickSample`]) runs on uninterrupted.
    ///
    /// # Interactions
    ///
    /// - The same restrictions as [`EffectDef::RemoveBuff`], for the same
    ///   reasons: an `ev_uptime: expected` buff cannot be extended (a
    ///   compile error), a bank buff cannot be the target of any effect
    ///   (a compile error), and in `Mode::Expected` a PROC-fired
    ///   extension of a buff some sim expression reads fails closed at
    ///   `sim::run`, naming Monte Carlo.
    /// - Allowed on actions, segments and procs (it free-casts nothing).
    /// - An extension does not reapply: `on_reapply` is not consulted,
    ///   no snapshot is re-captured, and no reaction delay starts.
    ExtendBuff(ExtendBuff),
    /// Take up to [`Spend::amount`] of a resource NOW, from any effect
    /// list — a cost paid by something that is not a rotation cast
    /// starting (SimulationCraft's Void Metamorphosis: each tick of the
    /// form's Fury drain, a periodic buff's free cast, takes 2 Fury; a
    /// Void Ray tick outside the form takes 5).
    ///
    /// # Default
    ///
    /// None; the entry names its resource and its amount explicitly.
    ///
    /// # Evaluation instant
    ///
    /// Where the effect sits in its list, like every effect (an action's
    /// or segment's effects run at its landing, after its damage and
    /// gains; a proc's when it fires). The pool is settled to now (its
    /// regen credited), then loses `min(amount, pool)`: a spend never
    /// takes the pool below 0, and on an empty pool it takes nothing (a
    /// positive amount there still ends the pool's
    /// [`BuffDef::ends_when_empty`] buffs).
    /// Later entries of the same list, and everything after, read the
    /// lowered pool.
    ///
    /// # Interactions
    ///
    /// - Not a cost: it never gates or delays a cast, does not stamp
    ///   `spent.<resource>` (which stays the most recent rotation cast's
    ///   payment), and does not count as starving the pool.
    /// - Allowed on actions, segments and procs (it free-casts nothing),
    ///   so a periodic tick's or a `delayed_cast`'s free cast can spend.
    /// - A pool of discrete units ([`ResourceDef::units`]) cannot be
    ///   spent this way (a compile error naming the owner).
    /// - Traced as a `Cost` resource change of the cast or proc that ran
    ///   the list.
    Spend(Spend),
    /// Stop the actor's in-flight cast NOW — a hard cast before it
    /// completes, or a channel before its last segment lands — as the
    /// game does when something ends the state a cast needs
    /// (SimulationCraft's Void Metamorphosis: the form ending interrupts
    /// the Predator's Wake or Devour being cast in it). Written
    /// `{ "interrupt_cast": { "refund": true } }`.
    ///
    /// # Default
    ///
    /// None; see [`InterruptCast::refund`] for its one field.
    ///
    /// # Evaluation instant
    ///
    /// Where the effect sits in its list. With no rotation cast
    /// committed (the actor idle, or the cast already landing its last
    /// part) it does nothing. A cast is committed from its start: one
    /// whose own cost, or a start proc, sets the interruption off is
    /// interrupted before it goes further, and an instant opening
    /// segment can interrupt its own channel. Otherwise the cast ends at
    /// once: its pending completion or
    /// next segment never lands (no damage, `gain`, effects or procs of
    /// it from here; segments already landed stay landed), a
    /// [`ActionDef::cooldown_from`] `landing` cooldown it has not armed
    /// stays unarmed, and its cast-start snapshot is dropped.
    ///
    /// # Interactions
    ///
    /// - The GCD the cast started runs on (or ends early, with
    ///   [`InterruptCast::gcd_after`]); the rotation decides again at
    ///   this instant, as after any event.
    /// - A cooldown armed at cast start stays armed; the cost paid at
    ///   cast start comes back only with [`InterruptCast::refund`].
    /// - No [`SimDefaults::channel_lag`] follows (the channel did not
    ///   end by landing), as for a cancelled channel.
    /// - Counted in the action's `cancelled`, and traced as a
    ///   `CastCancelled` with no replacement.
    /// - Later entries of the same list, and the decision after, read the
    ///   cast as gone (`casting.<action>` 0).
    /// - An in-cast action never takes the outer cast's place: the outer
    ///   cast is what is interrupted, and its cost what is refunded.
    /// - Allowed on actions, segments and procs (it free-casts nothing).
    ///   Inside an in-cast action ([`Rule::while_casting`]) it is a run
    ///   error: the outer cast is set aside there.
    InterruptCast(InterruptCast),
}

/// The payload of [`EffectDef::InterruptCast`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterruptCast {
    /// Give back the cost the interrupted cast paid at its start (each
    /// resource up to its max), as the game does for a hard cast whose
    /// cost is taken only when it completes.
    ///
    /// # Default
    ///
    /// `false`: the cost stays paid.
    ///
    /// # Evaluation instant
    ///
    /// At the interruption: each resource is settled to now, then
    /// credited what the cast paid of it (the amounts evaluated at its
    /// start), clamped to the resource's max; traced as `Gain`s.
    ///
    /// # Interactions
    ///
    /// `spent.<resource>` keeps the interrupted cast's payment until the
    /// next rotation cast starts. A refund can lift a pool off empty;
    /// nothing re-applies a buff its cost ended.
    #[serde(default)]
    pub refund: bool,
    /// Interrupt only a cast of one of these actions; any other cast in
    /// flight goes on (SimulationCraft's Void Metamorphosis ending
    /// interrupts Predator's Wake and Devour, while a Collapsing Star
    /// being cast finishes).
    ///
    /// # Default
    ///
    /// Empty: whatever cast is in flight.
    ///
    /// # Evaluation instant
    ///
    /// Resolved at `sim::compile`: an unknown action is a compile error
    /// naming the owner. Checked against the in-flight cast where the
    /// effect runs.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::InterruptCast`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// End the GCD the interrupted cast started no later than this many
    /// seconds after the interruption, as SimulationCraft does: the
    /// actor acts again ~0.2 s after the form's end cuts a cast, not
    /// when that cast's GCD would have ended.
    ///
    /// # Default
    ///
    /// `None`: the GCD runs on to its end.
    ///
    /// # Evaluation instant
    ///
    /// A literal, checked at `sim::compile` (finite, `>= 0`; anything
    /// else is a compile error naming the owner). Applied only when a
    /// cast is interrupted: the GCD then ends at the earlier of its own
    /// end and the interruption plus this.
    ///
    /// # Interactions
    ///
    /// Nothing when the effect interrupts nothing (an idle actor, or a
    /// cast its `actions` leaves out), and nothing to a GCD the cut cast
    /// did not start: an off-GCD cast runs under an earlier cast's GCD,
    /// which goes on. Cooldowns and a channel's lag are untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcd_after: Option<f64>,
}

/// Bitwise on `gcd_after`, as [`DelayedCast`] is on `after`.
impl PartialEq for InterruptCast {
    fn eq(&self, other: &Self) -> bool {
        self.refund == other.refund
            && self.actions == other.actions
            && self.gcd_after.map(f64::to_bits) == other.gcd_after.map(f64::to_bits)
    }
}
impl Eq for InterruptCast {}

/// The payload of [`EffectDef::Spend`]: which resource, and how much.
///
/// Equality compares a literal `amount` bitwise (`f64::to_bits`), as
/// [`ExtendBuff`]'s `by`, and an expression as text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spend {
    /// The resource the spend takes from.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// Resolved at `sim::compile`: an unknown resource, or a pool of
    /// discrete units, is a compile error naming the owner.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::Spend`].
    pub resource: String,
    /// How much to take: a literal or an expression.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// A literal is checked at `sim::compile`: it must be finite and
    /// `>= 0`, or the compile fails naming the owner. An expression (a
    /// proc `chance`'s symbols, but no `objective.<name>` read: a compile
    /// error) is evaluated every time the effect runs, before the pool
    /// changes; a non-finite or negative value is a run error naming the
    /// owner, the resource and the instant. More than the pool holds
    /// empties it.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::Spend`].
    pub amount: NumOrExpr,
}

impl PartialEq for Spend {
    fn eq(&self, other: &Self) -> bool {
        self.resource == other.resource
            && match (&self.amount, &other.amount) {
                (NumOrExpr::Num(a), NumOrExpr::Num(b)) => a.to_bits() == b.to_bits(),
                (NumOrExpr::Expr(a), NumOrExpr::Expr(b)) => a == b,
                _ => false,
            }
    }
}
impl Eq for Spend {}

/// The payload of [`EffectDef::ExtendBuff`]: which buff, and by how much.
///
/// Equality compares a literal `by` bitwise (`f64::to_bits`), as
/// [`DelayedCast`]'s `after`, and an expression as text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtendBuff {
    /// The buff whose live instances are extended.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// Resolved at `sim::compile`: an unknown buff is a compile error
    /// naming the action, segment or proc.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::ExtendBuff`].
    pub buff: String,
    /// Seconds added to every live instance's expiry: a literal or an
    /// expression (SimulationCraft's Demonic extends Metamorphosis by
    /// Eye Beam's hasted channel time).
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// A literal is checked at `sim::compile`: it must be finite and
    /// `>= 0` (`-0.0` counts as `0`; `0` is a no-op), or the compile
    /// fails naming the owner. An expression (a proc `chance`'s symbols,
    /// but no `objective.<name>` read: a compile error) is evaluated
    /// every time the effect runs, where it sits in its list (whether or
    /// not the buff is up); a non-finite or negative value is a run error
    /// naming the owner, the buff and the instant. A shortening is not
    /// supported.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::ExtendBuff`].
    pub by: NumOrExpr,
}

/// The payload of [`EffectDef::RemoveInstance`]: which buff, and which
/// of its instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveInstance {
    /// The buff losing an instance.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// Resolved at `sim::compile`: an unknown buff, or one that is not
    /// `on_reapply: "add_independent"`, is a compile error naming the
    /// owner.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::RemoveInstance`].
    pub buff: String,
    /// Which instance, in expiry order: `1` the earliest-expiring, `2`
    /// the next; `-1` the latest-expiring, `-2` the one before.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// Read against the live instances when the effect runs; `0` is a
    /// compile error naming the owner.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::RemoveInstance`].
    pub rank: i64,
}

impl PartialEq for ExtendBuff {
    fn eq(&self, other: &Self) -> bool {
        self.buff == other.buff
            && match (&self.by, &other.by) {
                (NumOrExpr::Num(a), NumOrExpr::Num(b)) => a.to_bits() == b.to_bits(),
                (NumOrExpr::Expr(a), NumOrExpr::Expr(b)) => a == b,
                _ => false,
            }
    }
}
impl Eq for ExtendBuff {}

/// The payload of [`EffectDef::DelayedCast`]: which action lands, and
/// when.
///
/// Equality compares `after` bitwise (`f64::to_bits`), so the type can be
/// `Eq` like the rest of [`EffectDef`]: `0.0` and `-0.0` entries are
/// unequal as config, though both compile to the same landing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelayedCast {
    /// The action free-cast at the landing.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// Resolved at `sim::compile`: an unknown or segmented action is a
    /// compile error naming the proc.
    ///
    /// # Interactions
    ///
    /// See [`EffectDef::DelayedCast`].
    pub action: String,
    /// Seconds from the firing instant to the landing.
    ///
    /// # Default
    ///
    /// Required (no default).
    ///
    /// # Evaluation instant
    ///
    /// A bare literal, checked at `sim::compile`: it must be finite and
    /// `>= 0` (`-0.0` counts as `0`), or the compile fails naming the
    /// proc.
    ///
    /// # Interactions
    ///
    /// `0` lands at the firing instant, after the firing transaction (see
    /// [`EffectDef::DelayedCast`]).
    pub after: f64,
}

impl PartialEq for DelayedCast {
    fn eq(&self, other: &Self) -> bool {
        self.action == other.action && self.after.to_bits() == other.after.to_bits()
    }
}
impl Eq for DelayedCast {}

/// Hand-written (P8a discipline, anticipated by the P8 spec): the derived
/// externally-tagged deserializer already rejected an unknown tag, but in
/// serde's own vocabulary ("unknown variant `apply_buf`…") — without the
/// crate's did-you-mean, and rejecting `_`-prefixed ANNOTATION keys that
/// every other nesting level accepts. This visitor speaks the crate's
/// shared `config_keys` wording instead ("unknown field `apply_buf` on
/// an effect entry — did you mean `apply_buff`?"), skips `_` keys, and
/// insists on exactly ONE effect key per entry — an entry IS one effect,
/// so `{}` and `{ "apply_buff": …, "cast_action": … }` are both spelled
/// out rather than half-read. Accepted inputs are otherwise exactly the
/// derive's; serialization is unchanged (the derive above).
impl<'de> Deserialize<'de> for EffectDef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        /// The two effect keys, in declaration order — the `known` list
        /// for the did-you-mean.
        const KNOWN: &[&str] = &[
            "apply_buff",
            "cast_action",
            "remove_buff",
            "remove_stack",
            "remove_instance",
            "delayed_cast",
            "extend_buff",
            "spend",
            "interrupt_cast",
        ];
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = EffectDef;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "an effect entry: `{ \"apply_buff\": … }`, `{ \"cast_action\": … }`, \
                     `{ \"remove_buff\": … }`, `{ \"remove_stack\": … }`, `{ \"remove_instance\": … }`, `{ \"delayed_cast\": … }`, `{ \"extend_buff\": … }`, `{ \"spend\": … }` or `{ \"interrupt_cast\": … }`",
                )
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<EffectDef, A::Error> {
                use serde::de::Error as _;
                let mut effect: Option<EffectDef> = None;
                while let Some(key) = map.next_key::<String>()? {
                    let parsed = match key.as_str() {
                        "apply_buff" => EffectDef::ApplyBuff(map.next_value()?),
                        "cast_action" => EffectDef::CastAction(map.next_value()?),
                        "remove_buff" => EffectDef::RemoveBuff(map.next_value()?),
                        "remove_stack" => EffectDef::RemoveStack(map.next_value()?),
                        "remove_instance" => EffectDef::RemoveInstance(map.next_value()?),
                        "delayed_cast" => EffectDef::DelayedCast(map.next_value()?),
                        "extend_buff" => EffectDef::ExtendBuff(map.next_value()?),
                        "spend" => EffectDef::Spend(map.next_value()?),
                        "interrupt_cast" => EffectDef::InterruptCast(map.next_value()?),
                        _ if key.starts_with('_') => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                            continue;
                        }
                        _ => {
                            return Err(A::Error::custom(crate::config_keys::unknown_key_message(
                                &key,
                                "an effect entry",
                                KNOWN,
                            )));
                        }
                    };
                    if effect.is_some() {
                        return Err(A::Error::custom(
                            "an effect entry takes exactly one of `apply_buff`, \
                             `cast_action`, `remove_buff`, `remove_stack`, `remove_instance`, \
                             `delayed_cast`, `extend_buff`, `spend` or `interrupt_cast`, got more than one",
                        ));
                    }
                    effect = Some(parsed);
                }
                effect.ok_or_else(|| {
                    A::Error::custom(
                        "an effect entry needs exactly one of `apply_buff`, `cast_action`, \
                         `remove_buff`, `remove_stack`, `remove_instance`, `delayed_cast`, \
                         `extend_buff`, `spend` or `interrupt_cast`",
                    )
                })
            }
        }
        d.deserialize_map(V)
    }
}

/// One proc: a chance-triggered, ICD-gated ordered list of effects
/// ([`ProcDef::effects`] — apply buffs, cast free actions) rolled on a
/// trigger event. The 0.x sugar fields [`ProcDef::apply_buff`] /
/// [`ProcDef::cast_action`] each spell a one-entry list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcDef {
    /// Which event this proc rolls its chance against.
    pub trigger: Trigger,
    /// Expression (over stats/conditions/sim-state) for the fire chance
    /// per qualifying roll.
    pub chance: String,
    /// Internal cooldown in seconds after firing (`0.0` = none).
    ///
    /// Must be finite and `>= 0`; anything else is a fail-closed
    /// `sim::compile` error. NaN in particular is rejected rather than
    /// tolerated — the executor gates on `now < icd_ready_at`, which is
    /// false for every `now` once that deadline is NaN, so a NaN `icd`
    /// would DELETE the internal cooldown instead of tightening it.
    #[serde(default)]
    pub icd: f64,
    /// Buff to apply when this proc fires.
    ///
    /// DEPRECATED (kept for 0.x; prefer [`ProcDef::effects`]): sugar for
    /// a one-entry `effects` list — `"apply_buff": "x"` desugars at
    /// `sim::compile` into `"effects": [ { "apply_buff": "x" } ]`,
    /// byte-for-byte the same compiled form. Setting it alongside an
    /// explicit `effects` list is a compile error (ambiguous order), and
    /// setting BOTH sugar fields at once stays the error it always was.
    /// A proc must end up with at least one effect after desugar.
    ///
    /// NB the sugar applies AT MOST ONE buff, where
    /// [`ActionDef::apply_buff`] takes a LIST — so `["x"]` here is a
    /// serde type error, and a bare `"x"` on an action is too. The
    /// harmonization the 0.3.0 docs deferred to ROADMAP is `effects`
    /// itself: one list shape, both entities, any number of entries.
    #[serde(default)]
    pub apply_buff: Option<String>,
    /// Action to cast for free (does not consume the rotation's decision
    /// slot) when this proc fires.
    ///
    /// DEPRECATED (kept for 0.x; prefer [`ProcDef::effects`]): sugar for
    /// a one-entry `effects` list, under exactly the rules on
    /// [`ProcDef::apply_buff`]. Unlike the buff effect, `cast_action` is
    /// PROC-only in the list form too — see [`ActionDef::effects`] for
    /// why an action cannot free-cast an action.
    #[serde(default)]
    pub cast_action: Option<String>,
    /// Trigger filter: this proc's [`ProcDef::trigger`] only considers
    /// casts of the LISTED actions. `None` (the default) means every
    /// action — rtce 0.2.0's behavior, and what every 0.2.0 config gets
    /// without naming the field.
    ///
    /// Applies to every trigger alike, because every trigger is an event
    /// of a cast: the filter names the action whose cast produced the
    /// event, so `on_hit`/`on_crit`/`on_non_crit` are filtered by the action
    /// that HIT.
    /// A filtered-out cast contributes NOTHING — in [`Trigger::OnHit`]'s
    /// EV accumulator it is not banked any more than an ICD-gated roll
    /// is, and in Monte Carlo mode it consumes no RNG draw.
    ///
    /// A proc-triggered free cast ([`ProcDef::cast_action`]) rolls no
    /// procs at all, so no event this filter could match ever originates
    /// there.
    ///
    /// # What it cannot express
    ///
    /// An inclusive list of casting actions, and nothing else. There is
    /// no negation and no "every action except" — an exclusion has to be
    /// written as the complementary list, which then has to be kept in
    /// step by hand as actions are added. And because the filter always
    /// matches the CASTING action, "on_hit, but only hits of actions
    /// other than this one" is not expressible at all. Left out
    /// deliberately for 0.3.0 rather than guessed at; noted in ROADMAP as
    /// a 0.4.0 candidate, where a real config should decide the shape.
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`: an unknown action name, and an EMPTY list —
    /// `actions: []` describes a proc that can never fire, which is a
    /// config mistake rather than a way to disable one. Write `None`
    /// (omit the key) for "every action".
    #[serde(default)]
    pub actions: Option<Vec<String>>,
    /// Per-proc override of [`SimDefaults::proc_rolls`] — how THIS
    /// proc's chance is rolled against a damaging cast's hits (see
    /// [`ProcRolls`] for the semantics, the default, and the
    /// interactions). `None` (the default) defers to the `defaults`
    /// block; two procs on one trigger may resolve to different
    /// policies.
    ///
    /// The override lives HERE, on the proc, because rolling is the
    /// proc's semantics — the hit count is already the action's
    /// (`hits_per_use`), and one action's hits can feed a per-cast proc
    /// and a per-hit proc in the same batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolls: Option<ProcRolls>,
    /// Ordered list of effects this proc executes when it FIRES — the
    /// first-class spelling of what [`ProcDef::apply_buff`] /
    /// [`ProcDef::cast_action`] each express one entry of. Executed in
    /// LIST order at the firing instant; a repeated entry applies that
    /// many times (the [`ActionDef::apply_buff`] list precedent). Between
    /// entries the sim-state tail is SEQUENTIAL (P7b): an `apply_buff`
    /// refolds the effective state, a `cast_action` free cast bumps
    /// `casts.<name>` and lands its gains/damage/own-ApplyBuff — so a
    /// later entry's `duration` expression sees all of it.
    ///
    /// Default: empty — but a proc must DO something, so a proc whose
    /// list is empty after the sugar fields desugar is a fail-closed
    /// `sim::compile` error. Setting this alongside either sugar field is
    /// an "ambiguous order" compile error: migrate the sugar into the
    /// list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectDef>,
    /// Whether the player perceives this proc's buff gains AT ONCE,
    /// bypassing [`SimDefaults::reaction`]: an expression (same symbols
    /// and legality as [`ProcDef::chance`]; `react.<buff>` is not legal
    /// here), truthy when nonzero like a rule's `when`. Written
    /// `"seen": "1"` for a spell that always crits, or e.g.
    /// `"seen": "buff.firestarter"` for a window that forces the crit.
    ///
    /// When it holds at a firing, every stack gain that firing's own
    /// `apply_buff` effects make on a buff some `react.<buff>` reads is
    /// perceived at once — see [`ReactionDef`]'s "Gains seen at once".
    /// A `cast_action` entry's free cast is an action: its effects keep
    /// the delay.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): every gain this proc makes draws its reaction
    /// delay, as before.
    ///
    /// # Evaluation instant
    ///
    /// Each FIRING, before its effects run, against the live state of
    /// that instant (the time-varying symbols refreshed, so an earlier
    /// fire in the same batch is visible): a cast's landing, or a
    /// travelling cast's impact ([`ActionDef::travel`]) when the proc
    /// rolls there, like its `chance`. No RNG draw, in either mode
    /// (EV evaluates it at each accumulator crossing).
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`: setting it without `defaults.reaction` (it
    /// would mean nothing), and the expression errors `chance` has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<String>,
    /// Damage events (`GameDef` `events`) this proc cannot roll with: a
    /// hit whose sampled outcome fired any of them presents this proc no
    /// roll. Written `"unless": ["miss"]` for a proc on landed hits only.
    ///
    /// # Default
    ///
    /// EMPTY: every qualifying hit rolls, as before.
    ///
    /// # Semantics
    ///
    /// - **Monte Carlo:** the hit's sampled fired mask (the one its
    ///   damage was priced with, `EventDef::unless` exclusions applied)
    ///   gates the proc BEFORE the ICD check and the draw, so an excluded
    ///   hit consumes no RNG draw — exactly as a filtered-out cast.
    ///   A travelling cast's impact rolls against the mask sampled at
    ///   its landing.
    /// - **Expected value:** the roll is weighted by the probability that
    ///   the trigger's own outcome holds AND none of the named events
    ///   fired. The named events have no `unless` of their own (compile),
    ///   so each fires at its own chance, independently: `on_hit` weighs
    ///   `Π (1 − p)` over the named events, `on_crit` weighs the crit's
    ///   raw chance times `Π (1 − p)` over the named events together with
    ///   the events the crit itself is `unless` (each counted once), and
    ///   `on_non_crit` weighs the `on_hit` weight minus the `on_crit` one.
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`: an unknown event name; an event with an
    /// `unless` of its own (its rate would depend on other events); a
    /// trigger that is not a hit (`on_cast`, `on_start`: no sampled
    /// outcome); and a proc applying an `ev_uptime: expected` buff (its
    /// uptime model has no exclusions). At run time, a hit sampled per
    /// hit (`crit_rolls: "per_hit"` with several hits), which keeps no
    /// per-hit mask — a positioned error naming the proc and action.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unless: Vec<String>,
    /// The most, in seconds, one gap between this proc's rolls adds to
    /// its clocks, the words `since_roll.<proc>` and `since_fire.<proc>`
    /// (the `sim` module's "Sim-state symbols"). With it,
    /// `since_roll` is the gap capped here and `since_fire` the SUM of
    /// the capped gaps since the last fire (or the fight's start), the
    /// running one included: real procs per minute, whose bad-luck clock
    /// gains at most 3.5 s a roll however far apart the rolls are.
    ///
    /// # Default
    ///
    /// ABSENT (`None`): both words read plain elapsed time, as before.
    ///
    /// # Evaluation instant
    ///
    /// Wherever either word is read; a gap is closed at each roll the
    /// clocks see (past [`ProcDef::actions`] and [`ProcDef::icd`]), after
    /// that roll's own `chance` is read. Both modes. No RNG draw.
    ///
    /// # Interactions
    ///
    /// Changes nothing but the two words of THIS proc, for every
    /// expression that reads them.
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`: a value that is not finite and `> 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roll_gap_max: Option<f64>,
    /// Whether a qualifying cast is a roll of this proc at all: an
    /// expression (same symbols and legality as [`ProcDef::chance`]),
    /// truthy when nonzero like a rule's `when`. Written
    /// `"rolls_if": "buff.totem"` for a real-procs-per-minute proc that
    /// is only tried while the totem is up, whose bad-luck clock must
    /// not run on the casts outside it. (A `chance` that is 0 there
    /// still rolls: it closes the gap and adds to `since_fire`.)
    ///
    /// # Default
    ///
    /// ABSENT (`None`): every cast that gets past [`ProcDef::actions`],
    /// [`ProcDef::unless`] and [`ProcDef::icd`] is a roll, as before.
    ///
    /// # Evaluation instant
    ///
    /// Once per cast, just before its `chance` and against the same live
    /// state. When it is 0 nothing follows: no `chance`, no RNG draw, no
    /// accumulation (expected mode), and the proc clocks
    /// ([`ProcDef::roll_gap_max`]) do not close a gap. Both modes.
    ///
    /// # Interactions
    ///
    /// `since_roll.<this proc>` and `since_fire.<this proc>` run on
    /// through refused casts as plain gaps, capped by `roll_gap_max`.
    ///
    /// # Fail-closed
    ///
    /// At `sim::compile`: the expression errors `chance` has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolls_if: Option<String>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this proc.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ProcDef {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "trigger",
        "chance",
        "icd",
        "apply_buff",
        "cast_action",
        "actions",
        "rolls",
        "effects",
        "seen",
        "unless",
        "roll_gap_max",
        "rolls_if",
    ];
}

/// A priority-list rotation (SimC-style): pure config, drivers may search
/// over rotations the same way they search over gear. The first eligible
/// [`Rule`] wins; hard gates (off cooldown, cost payable, not mid-cast)
/// are enforced by the engine automatically, `when` adds strategy on top.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rotation {
    /// Priority-ordered rules; the first eligible one wins each decision
    /// point. No rule eligible → time advances to the next event (waiting
    /// is modeled, never an infinite loop).
    pub rules: Vec<Rule>,
    /// Rotation variables, by name, with each iteration's starting
    /// value: state the rules keep across decisions (SimulationCraft's
    /// APL `variable`s). [`Rule::set`] rules assign them; expressions
    /// read them as `var.<name>`.
    ///
    /// - **Default:** none.
    /// - **Instant:** each iteration starts every variable at its value
    ///   here; only a [`Rule::set`] changes it.
    /// - **Interactions:** a value must be finite, and a name must be
    ///   a plain identifier (letters, digits, `_`): positioned compile
    ///   errors otherwise.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, f64>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Rotation {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &["rules", "variables"];
}

/// A [`Rule::set`] assignment: `var` takes `value`'s value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetVariable {
    /// The [`Rotation::variables`] entry assigned.
    pub var: String,
    /// The new value: an expression over the sim symbol space, evaluated
    /// when the rule runs.
    pub value: String,
}

/// One rotation rule: cast `action` when its hard gates pass and (if
/// present) `when` evaluates truthy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    /// The action this rule casts when eligible. Empty (the default) for
    /// a [`Rule::set`] rule, which casts nothing.
    #[serde(default)]
    pub action: String,
    /// Optional extra eligibility predicate over the sim symbol space
    /// (hard gates are automatic and need not be repeated here). Absent =
    /// always willing (subject to hard gates).
    #[serde(default)]
    pub when: Option<String>,
    /// Whether a cast started by this rule is a player-cancellable cast:
    /// at each NON-LAST segment boundary the player may drop it for a
    /// higher-priority rule.
    ///
    /// - **Default:** absent, which means `false` unless `interrupt_if` is
    ///   present, which implies `true`. (An `Option` so an explicit
    ///   `false` is distinguishable from absent: explicit `false`
    ///   together with `interrupt_if` is a compile error, a
    ///   contradiction, never guessed.)
    /// - **Instant:** the boundary: after that landing's whole
    ///   transaction (damage, effects, proc rolls, `casts`,
    ///   `segments_done`; `gain` is last-landing-only so it never fires at
    ///   a non-last boundary), before the next segment starts. Evaluated
    ///   on the plain effective build and phase. The check draws no RNG,
    ///   so EV and MC apply the same rule; the counts agree when the
    ///   scanned rules' inputs are deterministic.
    /// - **Interactions:** only meaningful for a segmented action with at
    ///   least 2 segments (otherwise there is no non-last boundary): any
    ///   other action is a positioned compile error. Only rules ranked
    ///   ABOVE this one (lower index) may cancel, each tested with the
    ///   normal decision logic (`when`, then cooldown ready, then
    ///   affordable now); the first eligible one wins, begins at the same
    ///   instant, and the cancelled action's `cancelled` count rises.
    ///   Same-rule and lower rules never cancel; a higher rule naming the
    ///   same action is a different rule and may. Cost already paid and
    ///   the cooldown armed at cast start stay; landed segments keep their
    ///   damage, effects and proc rolls; unlanded segments contribute
    ///   nothing, and action-level `gain` and `effects` (last-landing-only)
    ///   are NOT applied. A boundary at the horizon instant does not cancel
    ///   (the replacement could not begin).
    /// - **Segment words in the scan:** the cast is still in flight while
    ///   the higher rules are tested, so their `when` reads THIS
    ///   boundary's `segments_done` / `segments_remain` (not the `0` a
    ///   rotation decision sees — a higher rule `when: "segments_done >=
    ///   1"` is eligible only at a boundary). Their action's COST is
    ///   checked with both words at `0`, the world its cast start then
    ///   pays in, so what is afforded is what is paid. A winner whose
    ///   own first segment is instant lands at once and may itself be
    ///   cancelled at the same instant, if its rule interrupts.
    /// - **No cast-id guard (yet):** a cancel happens before the next
    ///   segment landing is scheduled, so no stale landing event can
    ///   exist; the staleness guard is needed only once outside
    ///   interruptions can land mid-segment (a later slice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt: Option<bool>,
    /// Optional predicate gating the cancel: the rule's cast is
    /// cancellable at a boundary only when this is truthy there.
    ///
    /// - **Default:** absent = always willing at every non-last boundary
    ///   (when `interrupt` is true). Present implies `interrupt: true`.
    /// - **Instant:** the segment boundary, after the landing's
    ///   transaction, on the plain effective build and phase; reads
    ///   `segments_done` / `segments_remain` as of that boundary (for
    ///   example `segments_done` is 1 after the first landing). May read
    ///   `objective.<name>` (the same legality as `when`, so the
    ///   `ev_uptime` forbidden-read check applies).
    /// - **Interactions:** same constraints as `interrupt` (segmented,
    ///   at least 2 segments); a falsy value means no cancel at that
    ///   boundary, and the cast simply continues. Not evaluated at a
    ///   boundary at the horizon instant (no cancel is possible there).
    ///   Draws no RNG, though it may read state that MC samples (a
    ///   proc-applied buff, say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt_if: Option<String>,
    /// Let this rule's cancel cut inside the GCD lock —
    /// SimulationCraft's `interrupt_immediate`. The higher rule that
    /// decides the cut is tested for eligibility with the GCD lock
    /// ignored (its `when`, cooldown and cost still apply), and the
    /// rotation's next cast waits for the lock to end as usual.
    ///
    /// - **Default:** `false`: a GCD-bound higher rule held by the lock
    ///   does not cut.
    /// - **Instant:** the cancel check's (see
    ///   [`SimDefaults::interrupt_before_landing`]).
    /// - **Interactions:** needs `interrupt` (or `interrupt_if`) and
    ///   [`SimDefaults::interrupt_before_landing`], whose cut begins
    ///   nothing and leaves the next cast to a decision; under the
    ///   default check a cut begins the winner at once, which the lock
    ///   would forbid. Both are compile errors when missing. An off-GCD
    ///   higher rule is unaffected.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupt_immediate: bool,
    /// Whether this rule may BEGIN its action while another cast is in
    /// flight — SimulationCraft's `use_while_casting`.
    ///
    /// - **Default:** `false`: no rule begins while a cast is in flight,
    ///   the pre-existing behavior.
    /// - **Instant:** a decision made while a cast is in flight — after
    ///   any queue event during the cast, and at each
    ///   [`SimDefaults::poll`] — scans ONLY `while_casting` rules, in
    ///   priority order, through the ordinary `when` → cooldown → cost
    ///   gates; the first eligible one begins at that instant. It runs
    ///   the whole cast pipeline (cost, cooldown, `gain`, damage,
    ///   effects, proc rolls) and completes at once, being instant; a
    ///   decision chains (the instant-chain limit applies) until no
    ///   `while_casting` rule is eligible. Outside a cast the rule is an
    ///   ordinary rule.
    /// - **Interactions:** the action must be INSTANT and OFF the GCD —
    ///   `cast_time` the literal `"0"`, no `segments`, and its resolved
    ///   `gcd` absent or literal `0` — and the rule may not
    ///   `interrupt`; anything else is a compile error naming the rule.
    ///   The cast in flight is untouched: its cost, cooldown and
    ///   completion time stand, a `cast_start` snapshot it captured is
    ///   still what it lands with, and `casting.<action>` /
    ///   `cast_remaining` keep describing it (also to the in-cast
    ///   action's own effects and procs). `segments_done` /
    ///   `segments_remain` read `0` inside the in-cast action, as at any
    ///   decision. `prev_gcd.<action>` is not changed (the action is off
    ///   the GCD).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub while_casting: bool,
    /// Whether a cast this rule starts CHAINS: at its last non-last
    /// segment boundary (one segment left) the rule casts its action
    /// again at once, and the new cast carries the cut cast's unlanded
    /// segments — SimulationCraft's `chain=1` on a channel, whose
    /// remaining ticks roll into the recast.
    ///
    /// - **Default:** `false`: a cast runs to its last landing, unless
    ///   [`Rule::chain_if`] alone makes it chain.
    /// - **Instant:** the boundary, after that landing's whole
    ///   transaction, as for [`Rule::interrupt`]: on the plain effective
    ///   build and phase, never at the horizon instant, drawing no RNG
    ///   (EV and MC apply the same rule).
    /// - **The scan:** a decision at this instant — the rotation's rules
    ///   in rank order down to the lowest rule of this rule's chain set
    ///   (itself, or with [`Rule::chain_group`] every rule of the group),
    ///   each through the normal gates
    ///   (`when`, then cooldown ready, then affordable now, under the GCD
    ///   lock). The chain happens only when the first eligible rule casts
    ///   an action of the chain set — the action list would pick the
    ///   channel again, by ACTION: a rule outside the set casting the
    ///   same action counts. That action begins at this instant, owned
    ///   by the set's rule naming it (whose chain points then apply),
    ///   pays its cost and arms its cooldown as any cast does, and
    ///   counts as a cast at its first landing. Any other first eligible
    ///   action, or none, means no chain: the cast continues, and the
    ///   rotation decides at its end. A chain is not a cancel:
    ///   `cancelled` does not rise.
    /// - **Carried segments:** the new cast lands its own segments, then
    ///   one more per unlanded segment of the cut cast, each a copy of
    ///   its OWN last segment (duration, damage, effects and measure,
    ///   evaluated as that segment's are). `segments_remain` counts them,
    ///   so a chained cast may chain again at its own last boundary, and
    ///   its action-level `gain` and `effects` run at its true last
    ///   landing. The cut cast's action-level `gain` and `effects` never
    ///   run (it did not complete).
    /// - **Interactions:** the action needs at least 2 segments (a
    ///   positioned compile error). With [`Rule::chain_if`] the last
    ///   boundary still chains unconditionally and `chain_if` adds
    ///   earlier chain points. With [`Rule::interrupt`] /
    ///   [`Rule::interrupt_if`] too (SimulationCraft's Drain Soul,
    ///   `chain=1,interrupt_if=...`) the chain check runs first at each
    ///   boundary; only when it does not chain (no chain point, or the
    ///   scan's first eligible rule casts an action outside the chain
    ///   set) does the cancel check run, as for any interrupting rule.
    ///   Under [`SimDefaults::interrupt_before_landing`] the cut is
    ///   decided before the landing, so it comes first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chain: bool,
    /// A conditional chain point — SimulationCraft's `early_chain_if`:
    /// the cast chains at a non-last boundary where this is truthy,
    /// carrying every unlanded segment.
    ///
    /// - **Default:** absent: with `chain: true` only the last boundary
    ///   chains; without it the rule does not chain.
    /// - **Instant:** a non-last boundary, as for [`Rule::chain`]; reads
    ///   `segments_done` / `segments_remain` as of that boundary.
    /// - **With `chain: true`:** read at each non-last boundary BEFORE
    ///   the last (the one-segment-left boundary chains without reading
    ///   it) — an extra, earlier chain point.
    /// - **Without `chain`:** read at EVERY non-last boundary, the
    ///   one-segment-left boundary included, and the cast chains there
    ///   and nowhere else; where it is falsy the cast continues, to its
    ///   last landing if it never holds. So `"and(segments_remain <= 1,
    ///   buff.x)"` chains at the penultimate landing only while `x` is
    ///   up.
    /// - **Interactions:** everything else is [`Rule::chain`]'s: the
    ///   scan (the chosen rule still passes its own gates, and must cast
    ///   an action of the chain set), carried segments, never at the
    ///   horizon, no RNG draw, `cancelled` unchanged,
    ///   [`Rule::chain_group`] allowed, and an `interrupt` /
    ///   `interrupt_if` checked after it. Alone it too needs an action of
    ///   at least 2 segments (a positioned compile error).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_if: Option<String>,
    /// The chain set's name: a chaining cast of this rule scans every
    /// rule with the same `chain_group`, in rank order, instead of
    /// itself alone — for variants of one channel (a faster version
    /// under a buff) that chain into each other.
    ///
    /// - **Default:** absent: the rule chains only into itself.
    /// - **Instant:** compile time (structure only).
    /// - **Interactions:** needs `chain: true` or [`Rule::chain_if`] (a
    ///   compile error otherwise). The chain points are the cut cast's
    ///   own rule's (`chain`, `chain_if`, or both).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_group: Option<String>,
    /// A per-rule cooldown, seconds — SimulationCraft's `line_cd`: after
    /// this rule begins its action, it may not begin it again until
    /// `line_cd` seconds have passed.
    ///
    /// - **Default:** absent: no per-rule cooldown.
    /// - **Instant:** armed when the rule begins a cast (a rotation
    ///   decision, a cancel's or a chain's replacement cast, or an
    ///   in-cast action); read by the rule's gates like a cooldown, so
    ///   the decision's wake time sees it.
    /// - **Interactions:** the rule's own: another rule casting the
    ///   same action neither arms nor reads it (unless they share a
    ///   [`Rule::line_cd_group`]), and the action's own cooldown is
    ///   unchanged. Must be finite and positive (a positioned compile
    ///   error otherwise). Each iteration starts with every rule ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_cd: Option<f64>,
    /// Rules sharing a `line_cd` timer — SimulationCraft's one action
    /// line reached through several `call_action_list`s.
    ///
    /// - **Default:** absent: the rule's `line_cd` is its own.
    /// - **Instant:** any rule of the group beginning a cast arms the
    ///   group's timer; every rule of the group reads it.
    /// - **Interactions:** needs a [`Rule::line_cd`], the same one in
    ///   every rule of the group; a `set` rule takes none (positioned
    ///   compile errors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_cd_group: Option<String>,
    /// Make this rule a variable assignment instead of a cast —
    /// SimulationCraft's `variable,name=X,value=E` entry: when the
    /// decision scan reaches the rule and its `when` holds, the
    /// [`Rotation::variables`] entry `var` takes the value of `value`
    /// (an expression over the sim symbol space), readable as
    /// `var.<name>` by every later rule and every later scan.
    ///
    /// - **Default:** absent: the rule casts `action`.
    /// - **Instant:** at a rotation decision only, in rank order: a set
    ///   ranked below the rule the decision casts does not run on that
    ///   scan, and each scan after an instant cast runs the sets above
    ///   its pick again. In-cast scans, cancels and chains skip it.
    /// - **Interactions:** `action` must be empty, and the rule may not
    ///   set `interrupt`, `interrupt_if`, `interrupt_immediate`,
    ///   `while_casting`, `chain`, `chain_if`, `chain_group` or
    ///   `line_cd` (positioned compile errors). `var` must be declared
    ///   in [`Rotation::variables`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<SetVariable>,
    /// Unknown keys collected at parse — see [`SimDef`]'s "Unknown keys"
    /// section: `_`-prefixed annotations survive round-trips; anything
    /// else fails closed at `sim::compile`, naming this rule's position
    /// and action.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Rule {
    /// The declared field names, for `sim::compile`'s unknown-key walk.
    /// Staleness here only degrades the did-you-mean, never
    /// correctness — see `config_keys`' module docs ("Staleness").
    pub(crate) const KNOWN_KEYS: &'static [&'static str] = &[
        "action",
        "when",
        "interrupt",
        "interrupt_if",
        "interrupt_immediate",
        "while_casting",
        "chain",
        "chain_if",
        "chain_group",
        "line_cd",
        "line_cd_group",
        "set",
    ];
}

/// Verbatim from docs/superpowers/specs/2026-07-22-p6-sequencing-design.md
/// "Config surface" section (jsonc comments stripped — serde_json has no
/// comment support; every key/value is copied unchanged, including the
/// `cast_time` formula `"1.0 / base_aps"`). Every position that P7b made
/// expression-valued is a plain JSON NUMBER here, which is exactly what
/// makes this the 0.2.0 compatibility fixture — shared by this module's
/// parse test and `sim::exec`'s behavioral one, so there is ONE copy and
/// no unchecked claim of byte-identity between two.
#[cfg(test)]
pub(crate) const P6_SPEC_SIMDEF_JSON: &str = r#"{
      "resources": {
        "mana": { "max": "max_mana", "regen_per_sec": "mana_regen" }
      },
      "actions": {
        "fireball": {
          "cast_time": "1.0 / base_aps",
          "cooldown": 0.0,
          "cost": { "mana": 40.0 },
          "gain": {},
          "damage": {
            "stats": { "coeff_pct": 200.0, "hits_per_use": 1.0 }
          }
        }
      },
      "buffs": {
        "vuln_window": { "duration": 4.0, "conditions": { "vulnerable": 1.0 } },
        "combustion":  { "duration": 8.0,
                         "contributions": [{ "bucket": "indep", "value": 25.0 }] },
        "burning":     { "duration": 6.0, "tick_objective": "dot_dps" }
      },
      "procs": {
        "conflagrate": { "trigger": "on_crit",
                         "chance": "lucky_hit_chance / 100 * 0.3",
                         "icd": 2.0,
                         "apply_buff": "combustion" }
      },
      "damage_objective": "hit_after_dr"
    }"#;

#[cfg(test)]
mod tests {
    use super::*;

    // Verbatim from the spec's "Rotation (candidate-domain …)" section.
    const ROTATION_JSON: &str = r#"{ "rules": [
      { "action": "frost_nova", "when": "cooldown.frost_nova == 0 and buff.vuln_window == 0" },
      { "action": "fireball",   "when": "mana >= 40" },
      { "action": "basic_bolt" }
    ]}"#;

    #[test]
    fn on_non_crit_trigger_parses() {
        let t: Trigger = serde_json::from_str(r#""on_non_crit""#).unwrap();
        assert_eq!(t, Trigger::OnNonCrit);
        assert_eq!(serde_json::to_string(&t).unwrap(), r#""on_non_crit""#);
    }

    #[test]
    fn simdef_round_trips_the_spec_example_verbatim() {
        let def: SimDef = serde_json::from_str(P6_SPEC_SIMDEF_JSON).unwrap();

        assert_eq!(def.resources["mana"].max, "max_mana");
        assert_eq!(def.resources["mana"].regen_per_sec, "mana_regen");

        let fireball = &def.actions["fireball"];
        assert_eq!(fireball.cast_time.as_deref(), Some("1.0 / base_aps"));
        // P7b: these four positions became `NumOrExpr`. Untagged serde
        // must keep reading the spec's plain JSON NUMBERS as `Num` — this
        // is the 0.2.0 backward-compatibility contract at the parse layer
        // (the behavioral half is pinned in `sim::exec`'s tests).
        assert_eq!(fireball.cooldown, NumOrExpr::Num(0.0));
        assert_eq!(fireball.cost["mana"], NumOrExpr::Num(40.0));
        assert!(fireball.gain.is_empty());
        let dmg = fireball.damage.as_ref().unwrap();
        assert_eq!(dmg.stats["coeff_pct"], NumOrExpr::Num(200.0));
        assert_eq!(dmg.stats["hits_per_use"], NumOrExpr::Num(1.0));

        assert_eq!(def.buffs["vuln_window"].duration, NumOrExpr::Num(4.0));
        assert_eq!(def.buffs["vuln_window"].conditions["vulnerable"], 1.0);
        assert_eq!(def.buffs["combustion"].contributions.len(), 1);
        assert_eq!(def.buffs["combustion"].contributions[0].bucket, "indep");
        assert_eq!(def.buffs["combustion"].contributions[0].value, 25.0);
        // P7c-T2: `tick_objective` became an object, and the spec's BARE
        // STRING must still mean exactly what it meant in 0.2.0 — the
        // live rate, never a snapshot.
        assert_eq!(
            def.buffs["burning"].tick_objective,
            Some(TickObjective::live("dot_dps"))
        );

        let proc = &def.procs["conflagrate"];
        assert_eq!(proc.trigger, Trigger::OnCrit);
        assert_eq!(proc.chance, "lucky_hit_chance / 100 * 0.3");
        assert_eq!(proc.icd, 2.0);
        assert_eq!(proc.apply_buff.as_deref(), Some("combustion"));
        assert_eq!(proc.cast_action, None);

        assert_eq!(def.damage_objective, "hit_after_dr");

        // Round-trip through serde again (idempotence).
        let reparsed: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(reparsed.damage_objective, def.damage_objective);
    }

    // P7b: the same five positions, written as STRINGS this time — the
    // untagged enum's other arm. Both arms round-trip, so a config may mix
    // them freely (`"cost": { "mana": 40.0, "rage": "10 + rage_cost" }`).
    const EXPR_SIMDEF_JSON: &str = r#"{
      "actions": {
        "fireball": {
          "cast_time": "1.0 / base_aps",
          "cooldown": "5 + 5",
          "cost": { "mana": "20 + 10" },
          "gain": { "mana": 40.0 },
          "damage": { "stats": { "coeff_pct": "200 * 2", "hits_per_use": 1.0 } }
        }
      },
      "buffs": { "vuln_window": { "duration": "2 + bonus_dur" } },
      "damage_objective": "hit_after_dr"
    }"#;

    #[test]
    fn expression_valued_fields_deserialize_and_round_trip() {
        let def: SimDef = serde_json::from_str(EXPR_SIMDEF_JSON).unwrap();
        let fireball = &def.actions["fireball"];
        assert_eq!(fireball.cooldown, NumOrExpr::Expr("5 + 5".into()));
        assert_eq!(fireball.cost["mana"], NumOrExpr::Expr("20 + 10".into()));
        assert_eq!(fireball.gain["mana"], NumOrExpr::Num(40.0));
        let dmg = fireball.damage.as_ref().unwrap();
        assert_eq!(dmg.stats["coeff_pct"], NumOrExpr::Expr("200 * 2".into()));
        assert_eq!(dmg.stats["hits_per_use"], NumOrExpr::Num(1.0));
        assert_eq!(
            def.buffs["vuln_window"].duration,
            NumOrExpr::Expr("2 + bonus_dur".into())
        );

        // Serializing puts each arm back in its own JSON shape (number
        // stays a number, expression stays a string) — round-tripping a
        // config never rewrites a literal as `"40"`.
        let round: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(round.actions["fireball"].cooldown, fireball.cooldown);
        assert_eq!(round.actions["fireball"].gain["mana"], NumOrExpr::Num(40.0));
    }

    // P7c backward-compatibility contract at the parse layer: a 0.2.0
    // config names neither stack field, and must come out as exactly the
    // binary buff — ONE instance, refreshed on reapplication.
    #[test]
    fn omitted_stack_fields_default_to_one_instance_and_refresh() {
        let def: SimDef = serde_json::from_str(P6_SPEC_SIMDEF_JSON).unwrap();
        for name in ["vuln_window", "combustion", "burning"] {
            assert_eq!(def.buffs[name].max_stacks, 1, "{name}");
            assert_eq!(def.buffs[name].on_reapply, ReapplyPolicy::Refresh, "{name}");
        }
    }

    // STRUCTURAL guard, not a per-field one: serde's `#[serde(default)]`
    // attributes and the hand-written `impl Default` are two independent
    // spellings of "what a config that says nothing means", and nothing
    // in the language ties them together. A struct literal catches a
    // MISSING field; only this catches a field whose two defaults
    // DISAGREE — which would silently split Rust-constructed configs from
    // JSON-parsed ones, exactly the bug `max_stacks` was hand-defaulted
    // to avoid (`#[serde(default)]` on a `u32` is `0`, which this field
    // spells "unbounded"). Add every new field to BOTH.
    #[test]
    fn serde_defaults_and_impl_default_agree_field_for_field() {
        let bare: BuffDef = serde_json::from_str(r#"{ "duration": 0.0 }"#).unwrap();
        assert_eq!(
            bare,
            BuffDef::default(),
            "serde's per-field defaults must agree with `impl Default` — \
             a new BuffDef field belongs in BOTH"
        );
    }

    #[test]
    fn stack_fields_parse_and_round_trip_in_snake_case() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "buffs": {
                "charge":  { "duration": 5.0, "max_stacks": 3,
                             "on_reapply": "add_refresh_all" },
                "poison":  { "duration": 8.0, "max_stacks": 0,
                             "on_reapply": "add_independent" },
                "ignite":  { "duration": 4.0, "on_reapply": "strongest" }
              },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap();
        assert_eq!(def.buffs["charge"].max_stacks, 3);
        assert_eq!(def.buffs["charge"].on_reapply, ReapplyPolicy::AddRefreshAll);
        assert_eq!(def.buffs["poison"].max_stacks, 0); // 0 = unbounded
        assert_eq!(
            def.buffs["poison"].on_reapply,
            ReapplyPolicy::AddIndependent
        );
        // `strongest` PARSES — the vocabulary is complete; `sim::compile`
        // is where it is honestly rejected (see that module's tests).
        assert_eq!(def.buffs["ignite"].on_reapply, ReapplyPolicy::Strongest);
        assert_eq!(def.buffs["ignite"].max_stacks, 1);

        let round: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(
            round.buffs["charge"].on_reapply,
            ReapplyPolicy::AddRefreshAll
        );
        assert_eq!(round.buffs["poison"].max_stacks, 0);
    }

    // P7c-T2: the two `tick_objective` shapes. The bare string is the
    // 0.2.0 form and MUST stay live; the object form is the only way to
    // ask for snapshot semantics, and `snapshot` defaults to `false`
    // there too, so the two spellings of "live" agree.
    #[test]
    fn tick_objective_parses_both_the_bare_name_and_the_object_form() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "buffs": {
                "burning": { "duration": 6.0, "tick_objective": "dot_dps" },
                "poison":  { "duration": 8.0,
                             "tick_objective": { "objective": "dot_dps",
                                                 "snapshot": true } },
                "bleed":   { "duration": 5.0,
                             "tick_objective": { "objective": "dot_dps" } }
              },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap();
        assert_eq!(
            def.buffs["burning"].tick_objective,
            Some(TickObjective::live("dot_dps"))
        );
        assert_eq!(
            def.buffs["poison"].tick_objective,
            Some(TickObjective::snapshot("dot_dps"))
        );
        assert_eq!(
            def.buffs["bleed"].tick_objective,
            Some(TickObjective::live("dot_dps")),
            "`snapshot` omitted inside the object form must default to false"
        );

        // Round-trip: a LIVE objective goes back out as the bare string it
        // came from (a 0.2.0 config is never rewritten into the object
        // form), and a snapshot one keeps its object.
        let json = serde_json::to_string(&def).unwrap();
        assert!(
            json.contains(r#""tick_objective":"dot_dps""#),
            "a live tick_objective must serialize back to the bare string: {json}"
        );
        let round: SimDef = serde_json::from_str(&json).unwrap();
        assert_eq!(
            round.buffs["poison"].tick_objective,
            def.buffs["poison"].tick_objective
        );
        assert_eq!(
            round.buffs["bleed"].tick_objective,
            def.buffs["bleed"].tick_objective
        );
    }

    // Fail-closed: `"snapshots": true` is a typo, not a config that means
    // "live". Silently ignoring the key would silently give the WRONG DoT
    // semantics — the exact class of quiet wrong answer this crate exists
    // to refuse. P8a: the hand-written map visitor names the key and both
    // valid fields, instead of serde's "did not match any variant".
    #[test]
    fn an_unknown_key_inside_the_tick_objective_object_is_rejected() {
        let e = serde_json::from_str::<SimDef>(
            r#"{
              "buffs": { "poison": { "duration": 8.0,
                                     "tick_objective": { "objective": "dot_dps",
                                                         "snapshots": true } } },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains(
                "unknown field `snapshots`, expected `objective`, `snapshot`, `per` or `sample`"
            ),
            "got: {e}"
        );
    }

    // …but the `_` annotation namespace is open INSIDE the object form
    // too, like at every other nesting level (P8a).
    #[test]
    fn an_underscore_key_inside_the_tick_objective_object_is_accepted() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "buffs": { "poison": { "duration": 8.0,
                                     "tick_objective": { "objective": "dot_dps",
                                                         "snapshot": true,
                                                         "_why": "PoE2 ailment" } } },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap();
        assert_eq!(
            def.buffs["poison"].tick_objective,
            Some(TickObjective::snapshot("dot_dps"))
        );
    }

    // P8a: a malformed `NumOrExpr` names what was expected instead of
    // serde's "data did not match any variant of untagged enum NumOrExpr".
    #[test]
    fn a_malformed_num_or_expr_names_what_was_expected() {
        let e = serde_json::from_str::<SimDef>(
            r#"{ "actions": { "a": { "cast_time": "1", "cooldown": true } },
                 "damage_objective": "hit" }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("expected a number (literal) or a string (expression)"),
            "got: {e}"
        );
    }

    // P7d backward-compatibility contract at the parse layer: a 0.2.0
    // config names neither new field, and must come out as exactly the
    // 0.2.0 behavior — an action that applies nothing, and a proc that
    // considers EVERY action.
    #[test]
    fn omitted_action_scoping_fields_default_to_the_020_behavior() {
        let def: SimDef = serde_json::from_str(P6_SPEC_SIMDEF_JSON).unwrap();
        assert!(
            def.actions["fireball"].apply_buff.is_empty(),
            "an action that names no apply_buff applies nothing"
        );
        assert_eq!(
            def.procs["conflagrate"].actions, None,
            "a proc that names no `actions` filter considers every action"
        );
    }

    #[test]
    fn action_scoping_fields_parse_and_round_trip() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "actions": {
                "nova": { "cast_time": "0", "cooldown": 10.0,
                          "apply_buff": ["vuln_window", "chill"] },
                "bolt": { "cast_time": "1" }
              },
              "buffs": { "vuln_window": { "duration": 4.0 },
                         "chill":       { "duration": 2.0 } },
              "procs": {
                "scoped": { "trigger": "on_hit", "chance": "1",
                            "apply_buff": "chill", "actions": ["bolt"] },
                "global": { "trigger": "on_hit", "chance": "1",
                            "apply_buff": "chill" }
              },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap();
        // Source ORDER is preserved (it is the application order — see
        // `ActionDef::apply_buff`), so this is a Vec comparison, not a set
        // one.
        assert_eq!(def.actions["nova"].apply_buff, ["vuln_window", "chill"]);
        assert!(def.actions["bolt"].apply_buff.is_empty());
        assert_eq!(
            def.procs["scoped"].actions.as_deref(),
            Some(["bolt".to_string()].as_slice())
        );
        assert_eq!(def.procs["global"].actions, None);

        let round: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(
            round.actions["nova"].apply_buff,
            def.actions["nova"].apply_buff
        );
        assert_eq!(round.procs["scoped"].actions, def.procs["scoped"].actions);
        assert_eq!(round.procs["global"].actions, None);
    }

    // The same STRUCTURAL guard `BuffDef` carries, for the type P7d gave a
    // new field to. `ActionDef` derives `Default`, so its two spellings of
    // "what a config that says nothing means" are serde's `#[serde(default)]`
    // attributes and that derive — independent, and nothing in the language
    // ties them together. Add every new field to BOTH. (`ProcDef` has no
    // `Default` at all — `trigger`/`chance` are required — so there is no
    // second spelling of its defaults to disagree with.)
    #[test]
    fn action_def_serde_defaults_and_derived_default_agree_field_for_field() {
        let bare: ActionDef = serde_json::from_str("{}").unwrap();
        let derived = ActionDef::default();
        assert_eq!(bare.cast_time, derived.cast_time);
        assert_eq!(bare.segments.len(), derived.segments.len());
        assert_eq!(bare.cooldown, derived.cooldown);
        assert_eq!(bare.cost, derived.cost);
        assert_eq!(bare.gain, derived.gain);
        assert!(bare.damage.is_none() && derived.damage.is_none());
        assert_eq!(
            bare.measure, derived.measure,
            "a config that names no `measure` defers to the defaults \
             block (P8c) in both spellings of the default"
        );
        assert!(
            bare.measure.is_none(),
            "the deferred spelling is None, not a baked-in Measure value \
             — resolution against `defaults.measure` happens at sim::compile"
        );
        assert_eq!(
            bare.apply_buff, derived.apply_buff,
            "serde's per-field defaults must agree with the derived \
             `Default` — a new ActionDef field belongs in BOTH"
        );
        assert_eq!(
            bare.effects, derived.effects,
            "a config that names no `effects` means the empty list (P8b) \
             in both spellings of the default"
        );
        assert_eq!(
            bare.extra, derived.extra,
            "a config that says nothing collects nothing (P8a) — both \
             spellings of the default must be the empty map"
        );
    }

    #[test]
    fn omitted_cooldown_defaults_to_zero() {
        let def: SimDef = serde_json::from_str(
            r#"{ "actions": { "a": { "cast_time": "1" } }, "damage_objective": "hit" }"#,
        )
        .unwrap();
        assert_eq!(def.actions["a"].cooldown, NumOrExpr::Num(0.0));
        assert!(def.actions["a"].cost.is_empty());
    }

    // ==================================================================
    // P8b — the effects list at the parse layer. The JSON shape is the
    // design spec's, verbatim: externally tagged entries, list order
    // preserved, a repeated entry kept (repeats apply twice — the
    // executor half is pinned in `sim::exec`'s `effects_list` module).
    // ==================================================================
    #[test]
    fn effects_lists_parse_and_round_trip_the_spec_json() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "actions": {
                "frost_nova": { "cast_time": "0",
                                "effects": [ { "apply_buff": "vuln_window" } ] },
                "comet":      { "cast_time": "1" }
              },
              "buffs": { "vuln_window": { "duration": 4.0 },
                         "shock":       { "duration": 2.0 } },
              "procs": {
                "trigger_gem": { "trigger": "on_cast", "chance": "1", "icd": 3.0,
                                 "effects": [ { "apply_buff": "shock" },
                                              { "cast_action": "comet" },
                                              { "apply_buff": "shock" } ] }
              },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap();
        assert_eq!(
            def.procs["trigger_gem"].effects,
            vec![
                EffectDef::ApplyBuff("shock".into()),
                EffectDef::CastAction("comet".into()),
                EffectDef::ApplyBuff("shock".into()),
            ],
            "list order and the repeat are the config's own — preserved verbatim"
        );
        assert_eq!(
            def.actions["frost_nova"].effects,
            vec![EffectDef::ApplyBuff("vuln_window".into())]
        );
        assert!(def.actions["comet"].effects.is_empty());
        assert_eq!(def.procs["trigger_gem"].apply_buff, None);
        assert_eq!(def.procs["trigger_gem"].cast_action, None);

        // Round-trip: the externally-tagged shape serializes back as the
        // same single-key objects, and reparses to the same lists.
        let json = serde_json::to_string(&def).unwrap();
        assert!(
            json.contains(r#"{"apply_buff":"shock"}"#),
            "externally tagged, snake_case: {json}"
        );
        assert!(
            json.contains(r#"{"cast_action":"comet"}"#),
            "externally tagged, snake_case: {json}"
        );
        let round: SimDef = serde_json::from_str(&json).unwrap();
        assert_eq!(
            round.procs["trigger_gem"].effects,
            def.procs["trigger_gem"].effects
        );
        assert_eq!(
            round.actions["frost_nova"].effects,
            def.actions["frost_nova"].effects
        );
        // An EMPTY list does not serialize at all (skip-serializing-if),
        // so round-tripping a pre-P8b config never grows an `effects` key.
        assert!(
            !json.contains(r#""comet":{"cast_time":"1","effects""#),
            "an empty effects list must not appear in the output: {json}"
        );
        let sugar: SimDef = serde_json::from_str(P6_SPEC_SIMDEF_JSON).unwrap();
        assert!(
            !serde_json::to_string(&sugar).unwrap().contains("effects"),
            "a config that never wrote `effects` round-trips without it"
        );
    }

    // Fail-closed INSIDE an effect entry (P8a discipline): a typo'd key
    // must not be serde's unhelpful default. Before the hand-written
    // visitor, serde's derived externally-tagged enum said "unknown
    // variant `apply_buf`, expected `apply_buff` or `cast_action`" —
    // serviceable, but off-vocabulary ("variant") and without the shared
    // did-you-mean; this pins the P8a wording instead.
    #[test]
    fn a_typoed_key_inside_an_effect_entry_is_rejected_with_a_did_you_mean() {
        let e = serde_json::from_str::<SimDef>(
            r#"{
              "procs": { "lucky": { "trigger": "on_cast", "chance": "1",
                                    "effects": [ { "apply_buf": "x" } ] } },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains("unknown field `apply_buf`"),
            "got: {e}"
        );
        assert!(e.to_string().contains("an effect entry"), "got: {e}");
        assert!(
            e.to_string().contains("did you mean `apply_buff`"),
            "got: {e}"
        );
    }

    // …and the `_` annotation namespace stays open inside an effect
    // entry, like at every other nesting level (P8a).
    #[test]
    fn an_underscore_key_inside_an_effect_entry_is_accepted() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "procs": { "lucky": { "trigger": "on_cast", "chance": "1",
                                    "effects": [ { "apply_buff": "x",
                                                   "_src": "aspect" } ] } },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap();
        assert_eq!(
            def.procs["lucky"].effects,
            vec![EffectDef::ApplyBuff("x".into())]
        );
    }

    // An effect entry is exactly one effect: an empty object (or one
    // holding only annotations) and a two-effect object are both rejected
    // with the expectation spelled out.
    #[test]
    fn an_effect_entry_takes_exactly_one_effect_key() {
        let e = serde_json::from_str::<SimDef>(
            r#"{
              "procs": { "lucky": { "trigger": "on_cast", "chance": "1",
                                    "effects": [ { "_note": "oops" } ] } },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains(
                "an effect entry needs exactly one of `apply_buff`, `cast_action`, `remove_buff`, `remove_stack`, `remove_instance`, `delayed_cast`, `extend_buff`, `spend` or `interrupt_cast`"
            ),
            "got: {e}"
        );
        let e = serde_json::from_str::<SimDef>(
            r#"{
              "procs": { "lucky": { "trigger": "on_cast", "chance": "1",
                                    "effects": [ { "apply_buff": "x",
                                                   "cast_action": "y" } ] } },
              "damage_objective": "hit_after_dr"
            }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("an effect entry takes exactly one of `apply_buff`, `cast_action`, `remove_buff`, `remove_stack`, `remove_instance`, `delayed_cast`, `extend_buff`, `spend` or `interrupt_cast`, got more than one"),
            "got: {e}"
        );
    }

    // ==================================================================
    // P8c — the `defaults` block and `measure` at the parse layer.
    // ==================================================================

    // Backward-compatibility contract at the parse layer: a config that
    // never wrote `defaults` (every 0.2.0/0.3.0 config) gets every knob
    // at its 0.3.0-behavior value, and round-trips WITHOUT the block.
    #[test]
    fn an_omitted_defaults_block_means_cast_complete_and_never_reappears() {
        let def: SimDef = serde_json::from_str(P6_SPEC_SIMDEF_JSON).unwrap();
        assert_eq!(def.defaults.measure, Measure::CastComplete);
        assert_eq!(def.defaults.event_order, EventOrder::Scheduled);
        assert_eq!(def.defaults.proc_rolls, ProcRolls::PerCast);
        assert_eq!(def.defaults, SimDefaults::default());
        assert_eq!(def.actions["fireball"].measure, None);
        assert_eq!(def.procs["conflagrate"].rolls, None);
        let json = serde_json::to_string(&def).unwrap();
        assert!(
            !json.contains("defaults") && !json.contains("measure") && !json.contains("rolls"),
            "a config that never wrote the block round-trips without it: {json}"
        );
    }

    #[test]
    fn the_defaults_block_and_per_action_measure_parse_and_round_trip() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "defaults": { "measure": "cast_start" },
              "actions": {
                "bolt": { "cast_time": "1", "measure": "cast_complete" },
                "beam": { "cast_time": "1" }
              },
              "damage_objective": "hit"
            }"#,
        )
        .unwrap();
        assert_eq!(def.defaults.measure, Measure::CastStart);
        assert_eq!(def.actions["bolt"].measure, Some(Measure::CastComplete));
        assert_eq!(def.actions["beam"].measure, None, "deferral is None");

        let round: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(round.defaults, def.defaults);
        assert_eq!(round.actions["bolt"].measure, def.actions["bolt"].measure);
        assert_eq!(round.actions["beam"].measure, None);
    }

    // A `defaults` block holding ONLY `_` annotations is not vacuous —
    // annotations must survive a load-and-save, like at every other
    // nesting level (P8a).
    #[test]
    fn a_defaults_block_holding_only_annotations_survives_round_trips() {
        let def: SimDef = serde_json::from_str(
            r#"{ "defaults": { "_why": "cast-start package" },
                 "damage_objective": "hit" }"#,
        )
        .unwrap();
        assert_eq!(def.defaults.measure, Measure::CastComplete);
        let json = serde_json::to_string(&def).unwrap();
        assert!(
            json.contains(r#""_why":"cast-start package""#),
            "annotations survive: {json}"
        );
    }

    // A malformed `measure` VALUE is a parse error naming the variants —
    // serde's derived enum message, the same voice `on_reapply` and
    // `trigger` already speak (an unknown KEY inside the block is the
    // sim::compile walk's job instead — see `tests/unknown_keys.rs`).
    #[test]
    fn a_malformed_measure_value_names_the_two_variants() {
        let e = serde_json::from_str::<SimDef>(
            r#"{ "defaults": { "measure": "cast_startt" },
                 "damage_objective": "hit" }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("expected `cast_complete` or `cast_start`"),
            "got: {e}"
        );
    }

    // ==================================================================
    // P8d — `event_order` at the parse layer.
    // ==================================================================

    // The omitted-block contract extends to the new knob: every
    // 0.2.0/0.3.0 config gets `scheduled` (the existing
    // `an_omitted_defaults_block_means_cast_complete_and_never_reappears`
    // already asserts whole-struct default equality, which covers it —
    // this spells the knob out and pins the one-knob-named case).
    #[test]
    fn event_order_parses_and_naming_it_leaves_measure_at_its_default() {
        let def: SimDef = serde_json::from_str(
            r#"{ "defaults": { "event_order": "completions_first" },
                 "damage_objective": "hit" }"#,
        )
        .unwrap();
        assert_eq!(def.defaults.event_order, EventOrder::CompletionsFirst);
        assert_eq!(
            def.defaults.measure,
            Measure::CastComplete,
            "naming one knob must not disturb the other"
        );

        let round: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(round.defaults, def.defaults);
    }

    // A malformed `event_order` VALUE names the two variants — the same
    // serde-derived voice as `measure`'s
    // (`a_malformed_measure_value_names_the_two_variants`). The probe
    // value is the plausible one: `expires_first` is what today's
    // incidental "expiry usually wins" behavior LOOKS like it is called.
    #[test]
    fn a_malformed_event_order_value_names_the_two_variants() {
        let e = serde_json::from_str::<SimDef>(
            r#"{ "defaults": { "event_order": "expires_first" },
                 "damage_objective": "hit" }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("expected `scheduled` or `completions_first`"),
            "got: {e}"
        );
    }

    // ==================================================================
    // P8e — `proc_rolls` at the parse layer.
    // ==================================================================

    // The omitted-block contract extends to the third knob, and the
    // per-proc override round-trips: `Some` survives, `None` (deferral)
    // never reappears as a key.
    #[test]
    fn proc_rolls_and_the_per_proc_override_parse_and_round_trip() {
        let def: SimDef = serde_json::from_str(
            r#"{
              "defaults": { "proc_rolls": "per_hit" },
              "procs": {
                "spark": { "trigger": "on_hit", "chance": "0.2",
                           "apply_buff": "glow", "rolls": "per_cast" },
                "flare": { "trigger": "on_hit", "chance": "0.2",
                           "apply_buff": "glow" }
              },
              "buffs": { "glow": { "duration": 1.0 } },
              "damage_objective": "hit"
            }"#,
        )
        .unwrap();
        assert_eq!(def.defaults.proc_rolls, ProcRolls::PerHit);
        assert_eq!(
            def.defaults.measure,
            Measure::CastComplete,
            "naming one knob must not disturb the others"
        );
        assert_eq!(def.defaults.event_order, EventOrder::Scheduled);
        assert_eq!(def.procs["spark"].rolls, Some(ProcRolls::PerCast));
        assert_eq!(def.procs["flare"].rolls, None, "deferral is None");

        let round: SimDef = serde_json::from_str(&serde_json::to_string(&def).unwrap()).unwrap();
        assert_eq!(round.defaults, def.defaults);
        assert_eq!(round.procs["spark"].rolls, Some(ProcRolls::PerCast));
        assert_eq!(round.procs["flare"].rolls, None);
    }

    // A malformed `proc_rolls`/`rolls` VALUE names the two variants —
    // the same serde-derived voice as `measure`'s and `event_order`'s.
    // The probe values are the plausible ones: a `per_hitt` typo on the
    // block, and a `per_use` guess (the `hits_per_use` echo) on the proc.
    #[test]
    fn a_malformed_proc_rolls_value_names_the_two_variants() {
        let e = serde_json::from_str::<SimDef>(
            r#"{ "defaults": { "proc_rolls": "per_hitt" },
                 "damage_objective": "hit" }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains("expected `per_cast` or `per_hit`"),
            "got: {e}"
        );

        let e = serde_json::from_str::<SimDef>(
            r#"{ "procs": { "spark": { "trigger": "on_hit", "chance": "1",
                                       "apply_buff": "x", "rolls": "per_use" } },
                 "buffs": { "x": { "duration": 1.0 } },
                 "damage_objective": "hit" }"#,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains("expected `per_cast` or `per_hit`"),
            "got: {e}"
        );
    }

    #[test]
    fn rotation_round_trips_the_spec_example_verbatim() {
        let r: Rotation = serde_json::from_str(ROTATION_JSON).unwrap();
        assert_eq!(r.rules.len(), 3);
        assert_eq!(r.rules[0].action, "frost_nova");
        assert_eq!(
            r.rules[0].when.as_deref(),
            Some("cooldown.frost_nova == 0 and buff.vuln_window == 0")
        );
        assert_eq!(r.rules[1].action, "fireball");
        assert_eq!(r.rules[1].when.as_deref(), Some("mana >= 40"));
        assert_eq!(r.rules[2].action, "basic_bolt");
        assert_eq!(r.rules[2].when, None);
    }
}
