# Changelog

All notable changes to `rtce` and `rtce-testkit` are documented here.
Format loosely follows [Keep a Changelog](https://keepachangelog.com/);
versioning follows [SemVer](https://semver.org/) once published (0.x
until then, per semver's "anything goes" pre-1.0 clause).

## [Unreleased]

### Added
- `SimDefaults::chain_before_landing` (default `false` = the chain is
  decided after the landing, as before): a channel's `chain` /
  `chain_if` is decided before each non-last landing, on the state that
  segment lands into; the segment then lands and the recast begins.
  SimulationCraft's `chain=1` recasts inside the tick event, before the
  tick's impact. Pinned by
  `chain_before_landing_reads_the_pre_landing_state` (350 after / 400
  before) and
  `chain_before_landing_still_pays_and_yields_to_an_interrupt`.

### Changed
- A chaining rule (`chain` / `chain_if`) may also `interrupt` /
  `interrupt_if` (it was a compile error): at each boundary the chain
  check runs first, and only when it does not chain does the cancel
  check run. SimulationCraft's Drain Soul (`chain=1,interrupt_if=...`).
  Pinned by `a_chain_with_interrupt_if_chains_first_then_cuts` (800).
- `BankDef::period` is a `NumOrExpr` (Rust callers write `1.0.into()`);
  a literal deserializes, validates and runs exactly as before. An
  expression is legal only with `window: "dot"` (below); on a grid bank
  it is a compile error naming the buff, `period` and `window`.
- `extend_buff`'s `by` takes an expression as well as a number
  (`"by": "0.1 * time"`): evaluated every time the effect runs, where it
  sits in its list (whether or not the buff is up), with a proc
  `chance`'s symbols; a non-finite or negative value is a run error
  naming the owner, the buff and the instant, and an `objective.<name>`
  read is a compile error. A literal is validated at compile exactly as
  before. `ExtendBuff::by` is now a `NumOrExpr` (Rust callers write
  `0.3.into()`); equality compares a literal bitwise and an expression
  as text. Pinned by `tests/extend_buff.rs` (`"0.25 + time"` at 1 is the
  literal 1.25 pin, 800; `"0.25 + 2 * time"` 900; `time - 5` fails at
  t=1). SimulationCraft's Demonic (Metamorphosis extended by Eye Beam's
  hasted channel time).
- `free_cast_procs` chains: a hit proc that considers a flagged action
  may now `cast_action` or `delayed_cast` (it was a compile error), and
  a flagged target rolls its own hit procs in turn. Only a CYCLE fails
  closed, at compile, naming it (`free-cast cycle: `comet` -> proc
  `shatter` -> `shard` -> ...`), so the recursion stays bounded. Pinned
  by `tests/free_cast_procs.rs` (comet → shard at crit 100: 1200 vs 400
  at crit 0, delayed 1000; three deep 1600; the cycles). Configs that
  compiled before are unchanged.

### Fixed
- A `ProcDef::seen` application that gains no stack (the buff at its
  cap) ends a pending reaction, as one that gains a stack does; it was
  ignored, so the player kept missing the stack still pending.
  SimulationCraft (black box, Frost Death Knight, 1,000 fights): with
  two Killing Machines, the second from an auto attack less than 0.3 s
  ago, an Empower Rune Weapon that gives another is followed by the
  rule on `react = 2` 131 times of 131. Pinned by `tests/react.rs`
  (cap 1, gain at 0, a seen application at 0.2: react at 0.2, 0.5
  without `seen`; both `gains`, both modes).
- A buff-gated swing (`SwingDef::buff`) whose buff the pull's own
  decision applies starts its clock at the pull. The gate was checked
  after every event and every later decision but not after the first
  one, so the clock started at the next event instead (Havoc's opening
  swing 0.1 s late, then lost to Eye Beam). Pinned by
  `tests/summon_swing.rs` (an instant summon at 0 swings at 0, 2, 4).
- A `swing_hold: push` cast started in the same decision that opened a
  swing's gate pushes that swing too; it was skipped as idle. Pinned by
  `tests/summon_swing.rs` (1, 3, not 0, 2, 4).

### Added
- `ActionDef::cost_from` (`start`, the default, or `landing`): when a
  cast pays its `cost`. With `landing` the cost is still checked and
  evaluated at cast start, but paid first in the landing transaction, so
  a charge a cast-time spell spends recharges only from its landing
  (SimulationCraft consumes on execute: Shadow's Mind Blast). A cut cast
  pays nothing; a pool drained during the cast gives the landing what it
  holds, never below empty. Pinned by `tests/cost_from.rs` (one charge
  at 1/8 per second: casts 0, 10, 20 against 0, 8, 16; a cut cast leaves
  the charge; a pool drained mid-cast pays 40 of 60). Compile error,
  naming the action: `landing` on a segmented action. Mutation-checked.
  Configs that don't set it are unchanged. `ActionDef` and
  `CompiledAction` gain the field (`CostFrom`).
- `PeriodicDef::paid` (default `false`): each tick pays its action's
  `cost`; a tick that can't waits until linear regen covers it, fires
  then, and the clock restarts from that instant. Never payable: the
  clock tries again a `period` on. A pet on its own GCD spending energy
  (SimulationCraft's ghoul: a claw a second while it has 40 energy,
  else the moment it does). Pinned by `tests/periodic_paid.rs` (16/s
  off the grid: 0.5, 1.5, 2.5, 4.25, 6.75 …; both modes; a waiting tick
  dies with its clock; a tick that empties a pool ends its
  `ends_when_empty` buffs). Compile errors, naming the buff: no `cost`, and
  `paid` with `partial` or `per_instance`. Mutation-checked (not
  spending, re-checking on the grid, a never-payable tick stopping the
  clock, `paid` ignored each fail a pin). Configs that don't set it are
  unchanged. `PeriodicDef` and `CompiledPeriodic` gain the field.
- `PeriodicDef::paid_min` (an expression; needs `paid` and a one-resource
  `cost`): a paid tick waits until the pool holds `max(cost, paid_min)`
  but spends only the cost, and the threshold is read at each check (a
  pet that pools to 70 before a 40-energy claw outside its empowered
  form, 40 inside). A pooling tick waiting on a resource re-checks the
  moment a non-zero gain lands in it, not only when regen alone would
  cover it (a plain `paid` tick still waits on regen); a wait dies with
  its clock, so a re-summoned pet's first tick is its own; a wait that
  rounds to now pays now. Any paid tick (`paid_min` or not) waiting on
  a pool re-checks the moment that pool's regen or cap changes, since its
  wait was worked out at the old rate. Pinned by `tests/periodic_paid.rs`
  (pooling 0.5, 1.5, 5.5, 9.5; the threshold read per check; a gain at 3
  claws at 3; the woken tick replaces the waiting one; a threshold under
  the cost changes nothing; 4.0001/s ends; a gain wakes neither a plain
  `paid` tick, nor on 0, nor a dead wait; a regen change at 4 claws at
  5.25, not 6.5; a wait regen stops wakes when it resumes; a tick due
  now keeps its place). A cost now comes off a pool as capped, as a gain
  does (a cap lowered at that instant left the excess spendable). Compile errors, naming the
  buff: `paid_min` without `paid`, or on a cost of more than one
  resource. Mutation-checked. Configs that don't set it are unchanged.
- `GatherDef::expiry_discards` (opt-in; default `false` =
  byte-identical): a gathering buff that runs out drops its sum, so only
  an explicit end pays. With `each`, a compile error. Pinned by
  `tests/gather.rs` (0 against 60 at the expiry; 40, the second window
  alone, at a removal). SimulationCraft's Cryogenic Chamber (black box:
  30 s without a Remorseless Winter, nothing paid then or later, 8 of 8).
- `ActionDef::gain_random` and `ResourceDef::initial_random` (opt-in;
  absent = byte-identical): a uniform draw from `[0, x)` added to an
  action's gain, as one credit with `gain`, and to a pool's `initial`.
  Monte Carlo draws from a stream of its own, so no other roll moves; EV
  credits the mean, `x / 2`. A unit pool, an unknown resource and an
  `initial_random` without `initial` are compile errors; a start past
  `max` is a run error. Pinned by `tests/gain_random.rs` (EV 35, 58, 81
  against 10, 13, 16 without; 4,000 draws a quarter in each quarter; the
  same proc instants with and without). SimulationCraft's Thriving Growth
  (a bleed tick adds a uniform amount to an accumulator that starts
  anywhere below its threshold).
- `SimDefaults::queue_window_payable_only` (opt-in; default `false` =
  byte-identical): `queue_window` holds the list only for a rule whose
  cost is payable and whose cooldown is short, not for one short of a
  resource. Without `queue_window`, a compile error. Pinned by
  `tests/queue_window.rs` (a cost 0.5 s away: cast at 3.0, not 2.5; a
  cooldown 0.25 s away still 2.25). SimulationCraft's Feral Druid casts a
  free Shred at 32-34 energy with Rake (35) above it.
- `IdleWaitDef::nudges` (opt-in; absent = byte-identical): what else makes
  an actor waiting for a cost look at its list again, a fresh lag later:
  a resource regenerating past a listed amount, a listed buff's tick
  (`periodic` or `bank`), a listed buff applied, refreshed or ended. One
  check at a time: a nudge with a check already on its way for something
  that has happened moves nothing; a polling wait is not nudged. Unknown
  names, amounts not finite and > 0, a resource outside `resources` and a
  `ticks` buff that does not tick are compile errors. Pinned by
  `tests/idle_wait.rs` (2.1 against 5.1 without).
- `ProcDef::rolls_if` (default absent): an expression for whether a
  qualifying cast is a roll of the proc at all. When 0 there is no
  chance, no draw and no accumulation, and the proc clocks do not close
  a gap, which a `chance` of 0 does. A real-procs-per-minute proc tried
  only in a window (SimulationCraft's Totemic Rebound, black box: no
  roll while Surging Totem is down, and 3.5 s of bad luck for the 37 s
  gap). Pinned by `tests/proc_clocks.rs` (gated to 5: `since_fire` reads
  1.5 and 2.5 at 5 and 6, against 3.5 and 4.5 with a zero chance; both
  modes; no draw). Results of configs that don't set it are unchanged.
  `SimDef` struct literals gain the field.
- `ProcDef::roll_gap_max` (default absent): the most one gap between a
  proc's rolls adds to its clocks, so `since_roll.<proc>` is at most
  that and `since_fire.<proc>` sums the capped gaps since the last
  fire. SimulationCraft's real procs per minute: its bad-luck clock
  gains at most 3.5 s a roll (black box, rolls at 18.676 and 23.782 s:
  the time since the last proc goes 3.795 to 7.295). Pinned by
  `tests/proc_clocks.rs` (rolls at 1, 2, 5, 6 with 1.5: `since_fire`
  reads 1, 2, 3.5, 4.5; `since_roll` 1.5 at 5; both modes).
  Mutation-checked (the running cap, the closed sum and its reset each
  fail a pin). Results of configs that don't set it are unchanged.
  `SimDef` struct literals gain the field.
- `SwingDef::delay_first` (opt-in; absent = byte-identical): the swing
  clock starts at `start` without casting, evaluates the period then and
  lands its first swing one period later; that pending swing rescales
  with the period like any other. The start rolls no replacement or
  proc and is no rotation decision point. With `buff` it is a compile error naming the swing. SimC black
  box: its auto attack in every iteration after the first (Retribution's
  first Crusading Strike at 1.705 s, rescaled by a haste gain at 0).
  Pinned by `tests/swing_delay_first.rs` (period 2: 2, 4, 6 not 0, 2,
  4, 6; Frenzy at 1 brings the first in to 1.5; a `time >= 0.5` rule waits
  for the first swing at 2.5; gated fails closed).
- `BankDef::window` (`"window": "dot"`, default `"grid"`): a bank that
  pays out as a hasted SimulationCraft DoT whose reapplication rolls
  what is left into the new one — Retribution's Expurgation, measured
  black box. Each tick pays a fixed amount `A`; the last is partial,
  `A × (end − last) / p`. The period (literal or expression) is read
  at each deposit and after each whole tick, and a pending tick never
  moves. A first deposit `V` opens `[now, now + D]` with `A = V × P /
  D`; a later one rolls `R = A × ticks left` (the old schedule) into
  `A = (R + V) / ticks left` (the new end, the period read now), the
  window ending `D` after the pending tick, or `D` after now when that
  tick was the partial last one. A duration of 0, or a period `<= 0` at
  a deposit or a tick, is a run error naming the buff, as is a period
  too small to move the clock past the tick that read it (it would tick
  at that instant forever). A tick that summed periods leave within
  1e-9 s of the end is scheduled at the end exactly, so it orders after
  a phase boundary there. Absent, banks are
  byte-identical. Pinned by `tests/bank_dot.rs` (deposits of 9, period
  2, duration 9: ticks 2, 4, 6, 8 of 2 and 1 at 9, against the grid's
  five 1.8; a redeposit at 5 → window 15, 28/11 a tick; at 8.5 → window
  17.5, 40/19 a tick, no tick at 9; a period halved at 3 → seven ticks
  of 2, 14 from a 9 deposit; halved before a redeposit at 5 → 1.4 over
  6..15; `tick_scale` and `tick_action` on the partial tick; a period of
  `0.1 + 0.2 - 0.3` read at t=2 fails closed; ten ticks of 1.2 put the
  last at 12, not 11.999999999999998, in the next phase).
  `BankDef`, `CompiledBank` and `SimPlan` gain public fields
  (`window`; `window`, `dot_period`; `bank_periods`).
- `SimDefaults::idle_wait` (`"idle_wait": { "poll": 0.1, "lag_mean":
  0.095, "lag_stddev": 0.01, "resources": ["energy"] }`): how a FREE
  actor (no cast, GCD and channel lag over) whose decision started
  nothing waits — SimulationCraft's idle behaviour, measured black box
  on Subtlety Rogue. A rule held only by its cost, payable later by
  regeneration of a listed resource, is re-checked `max(0,
  Normal(lag_mean, lag_stddev))` after the cost is payable (one draw
  per wait, from its own stream; EV uses the mean); a gain meanwhile
  starts nothing but moves the check to that lag after the gain. Any
  other wait polls every `poll` seconds on a grid from its start (no
  draw). A cooldown coming ready keeps its exact wake, as does a cost
  short only of an unlisted resource (a cooldown modelled as a
  resource), and an event bringing one sooner moves that wake. A
  re-arm reads the waiting rule's `when` before its cost, a gain that
  leaves a cooldown-like blocker last turns the wait exact, and a wake
  armed for an earlier wait (or while busy) starts nothing. While waiting, no other event starts a rotation cast.
  Absent (the default), nothing changes: no event, no draw. Pinned by
  `tests/idle_wait.rs` (cost payable at 5.0 → cast 5.1, 10.1 vs 5.0,
  10.0 without; a swing's +30 energy at 2.0 → 2.1, not 2.0; polls from
  a 1.05 wait start → 1.35, not a swing's 1.27; cooldown at 0, 3, 6, 9
  exactly; an unlisted resource's charge at 2.0 exactly vs 2.1, and at
  a swing's 1.3 when the swing tops it up; a poll at `0.7 + 0.1` sees
  an expiry at 0.8; MC lag mean 0.095 / sd 0.01 over 1000 iterations).
- `PeriodicDef::last_tick_full`: with `partial`, the expiry's tick is
  a whole tick, not a share — a SimulationCraft channel whose ticks slow
  mid-way keeps its length and still ticks at its end at full damage.
  Only an expiry ticks, and a tick already landed at that instant means
  none, as with `partial`. Setting it without `partial` fails closed at
  `sim::compile`. Pinned by `tests/periodic.rs` (5 s, period 2: ticks
  at 2, 4 and a whole one at 5, 300 vs 250; at a 4 s expiry nothing
  more, 200; hasted to period 1 over 6.5 s: 600).
- A rotation decision that finds nothing to cast while the GCD is held
  now wakes again when the GCD ends (SimulationCraft's actor re-reads
  its list when it is ready). A rule waiting only on `gcd_remaining <= 0`
  (an off-GCD action's "only when ready") was otherwise asked again only
  at an unrelated event. Pinned by `gcd_wake` in `sim/exec.rs` (an
  off-GCD `o` after a 1.5 s GCD is cast at 1.5; without the wake, never).
  A request for a rotation wake already pending at the same instant now
  reuses it, so the GCD wake and a cooldown wake can't breed duplicates
  (they doubled each cast until the horizon drain bound aborted the run;
  pinned by `wakes_do_not_breed_duplicates`).
- `ProcDef::unless`: damage events a proc cannot roll with. A hit whose
  sampled outcome fired any named event presents the proc no roll, so
  `"unless": ["miss"]` keeps an `on_hit` proc to landed hits (an attack
  table's miss). Monte Carlo gates on the landing's fired mask before
  the ICD check and the draw (no draw for an excluded hit), and a
  travelling cast's impact uses the mask sampled at its landing.
  Expected value weighs the roll by the chance the trigger's outcome
  holds and no named event fired: `on_hit` the product of `(1 − p)`
  over the named events, `on_crit` the crit's raw chance times that
  product over the named events and the crit's own `unless` events,
  `on_non_crit` the difference. Fail closed at compile: an unknown event,
  an event with an `unless` of its own, a non-hit trigger, and a proc
  applying an `ev_uptime: expected` buff; at run time, hits sampled apart
  (`crit_rolls: "per_hit"` with several hits), naming the proc and action.
  Pinned by `tests/proc_unless.rs` (miss 100: `on_hit` unless miss 0 of 4
  bolts; EV crit 50 miss 50: 4 / 2 / 2 of 8 for on_hit / on_crit /
  on_non_crit; MC 50 / 25 / 25 of 100; on_crit unless block with the
  crit unless miss: 2 of 8). SimulationCraft's auto attack procs that
  need a landed swing (Windfury, Flametongue, Maelstrom Weapon).
- `Rule::line_cd_group`: rules naming one group share one `line_cd`
  timer: any of them beginning a cast arms it, and each reads it.
  SimulationCraft's one action line reached through several
  `call_action_list`s (a translator inlines a copy per call site). The
  group needs a `line_cd`, the same in every rule of it, and a `set` rule
  takes none: positioned compile errors. Pinned by
  `sim::exec::tests::line_cd` (two rules of group `g` with line_cd 3:
  `a` 4 casts in 10 s, `b` 6; in groups `g` and `h`, 7 and 3).
- `EventDef::unless`: events this one cannot fire with. A `crit` with
  `"unless": ["miss"]` never fires on a hit whose `miss` fired, so
  `on_crit` never sees a missed swing (it rolled apart before, and a
  crit proc had to carry `× (1 − miss)`, which fired on misses and
  missed landed crits). Monte Carlo draws the same uniforms and clears
  the excluded bit, so a config whose excluding event never fires keeps
  its draw stream; expected value weighs the excluded branch 0, and the
  `on_crit` weight is `chance × Π (1 − named chance)`. An unknown event,
  the event itself and a chain fail closed at `plan::compile`. With
  several branched stages each draws its own mask, and the merged mask
  a sampled hit reports (what `on_crit` reads) honours `unless` too: a
  miss in one stage clears a crit in another. Pinned
  by `tests/event_unless.rs` (crit 100 / miss 100: no `on_crit`, four
  `on_non_crit`; EV crit 50 / miss 50 over 8 bolts: 2 marks vs 4; MC
  2000 × 100: 25 vs 50). `EventDef` gained a public field: exhaustive
  struct literals need `unless: Vec::new()`.
- `InterruptCast::gcd_after` (default none, unchanged): the interrupted
  cast's GCD ends no later than this many seconds after the
  interruption, as SimulationCraft acts again ~0.2 s after the form's
  end cuts a cast. A literal, finite and `>= 0`, else a compile error
  naming the owner. Only a GCD the cut cast started is shortened: an
  off-GCD cast runs under an earlier cast's GCD, which goes on.
  `InterruptCast` equality compares it bitwise.
  Pinned by `tests/interrupt_cast.rs` (cut at 1.5 with `gcd_after:
  0.25`: bolts land at 2.75 and 3.75; with 2, the GCD's own end comes
  first: 3 and 4).
- `ActionDef::damage_needs_impact` (default `false`, unchanged): a
  travelling action's damage counts only if its impact happens. A
  landing, or a free cast (proc `cast_action`, `delayed_cast`, periodic
  tick, swing), whose impact `travel` seconds later falls past the fight
  horizon credits `0`; one exactly at the horizon counts. The damage is
  still measured and sampled at the landing (RNG draws unchanged); gain,
  effects, procs and bank deposits are untouched. Needs `travel > 0` (a
  compile error otherwise). Pinned by `tests/damage_needs_impact.rs`
  (1 s casts, 10 s fight: travel 1.5 deals 800 of 1000, travel 1 900;
  free casts 800 and 700). SimulationCraft drops a projectile in flight
  at the iteration's end (Demonology's Wild Imp bolts and Demonbolts).
- `interrupt_cast` effect (`{ "interrupt_cast": { "refund": true } }`):
  stops the actor's in-flight cast where the effect runs. A hard cast
  never lands; a channel keeps the segments it landed and lands no more.
  No damage, gain, effects or procs of the rest; a `cooldown_from:
  landing` cooldown stays unarmed; no `channel_lag` follows. Counted in
  `cancelled`, traced as a `CastCancelled` with an empty replacement;
  `refund` gives back the cast-start cost; `actions` limits it to casts
  of the actions named (an unknown one is a compile error). With nothing
  in flight it does nothing. A cast counts from its start: one whose own
  cost (or a start proc) ends the buff that interrupts is stopped before
  it goes further, and an instant opening segment can cut its own
  channel; an in-cast action never takes the outer cast's place; later
  effects read the cast as gone. A pending landing is guarded by a cast generation, so the
  stale one lands nothing. Pinned by `tests/interrupt_cast.rs`.
  SimulationCraft's Void Metamorphosis: the form ending interrupts the
  cast in progress.
- `ActionDef::cooldown_from`: `"start"` (the default, as before) or
  `"landing"`, where a cast-time action's cooldown is armed. With
  `landing` the cooldown (still evaluated at cast start) is armed first
  in the landing transaction; until then the action is not on cooldown
  and the trace's `cooldown_ready_at` at cast start is `None`. An
  instant cast is unchanged; a segmented action is a compile error
  naming it. Pinned by `tests/cooldown_from.rs` (a 2 s cast on a 10 s
  cooldown casts at 0/12/24 instead of 0/10/20; `cooldown.<name>` reads
  the full 10 at the landing). SimulationCraft's Summon Demonic Tyrant
  and Call Dreadstalkers.

- `SwingDef::ignore_hold`: a swing that no cast's `swing_hold` holds. A
  `push` cast leaves its landing where it was and a `skip` channel does
  not stop it landing; absent (`false`) holds it as before.
  SimulationCraft holds a player's own auto attacks around its casts but
  not its pet's (a Survival Hunter's pet through Boomstick). Pinned by
  `tests/swing_hold.rs` (a pet beside the held swing: `push` 700 vs 600
  held, `skip` 600 vs 400).

- `Rule::set` and `Rotation::variables`: rotation variables, state the
  rules keep across decisions (SimulationCraft's APL `variable` entries).
  A `set` rule casts nothing: when a decision scan reaches it and its
  `when` holds, the variable takes `value`; expressions read it as
  `var.<name>`. Each iteration starts at the declared values; cancels,
  chains and in-cast scans skip set rules. Malformed sets and variables
  fail closed at compile.
- `on_reapply: "add_keep"` (`ReapplyPolicy::AddKeep`): a stacking buff
  whose later applications add a stack (none at `max_stacks`) without
  moving the expiry the first one set, so the whole stack falls off
  `duration` after it opened (SimulationCraft's non-refreshing stacks;
  Balance's Starlord, 20 s from its first stack). Pinned by `mod stacks`
  in `sim/exec.rs`: duration 5, applications every 2 s, max 3 → uptime
  0.85, avg_stacks 1.45 (`add_refresh_all` never falls off); max 2 →
  avg_stacks 1.3. A reapplication keeps the pending expiry event, queue
  position included, so a periodic tick queued for the same instant
  still lands after it (`mod add_keep_expiry`).
- `Rule::line_cd`: a per-rule cooldown, SimulationCraft's `line_cd`.
  After the rule begins a cast (a decision, a cancel's or chain's
  replacement, an in-cast action) it may not begin another for that
  many seconds; the gates read it like a cooldown, so the decision wakes
  when it ends. It is the rule's alone: another rule casting the same
  action neither arms nor reads it. Not finite and positive is a
  positioned compile error. Pinned by `sim::exec`'s `line_cd` tests
  (`a` line_cd 3 over `b`, 1 s casts, 10 s: 4 and 6; alone at 2.5: 4).
  For Balance Druid's `cooldowns` list (Moonfire `line_cd=20`, Sunfire
  `line_cd=10`).
- `BuffDef::ends_when_empty` (`"ends_when_empty": "fury"`): a buff ends
  the instant a cost (after it is paid, the cooldown and GCD armed,
  before `on_start` procs) or a `spend` leaves that pool at 0 while it is
  up, as `remove_buff` ends it, so its `expire_action` runs. A positive
  spend that finds the pool already empty ends it too; regen, a spend of
  0 and an empty pool at application end nothing. Which buffs end is
  settled right after the payment, before any expire action runs.
  Compile errors, naming the buff: an unknown resource, a units pool, an
  `ev_uptime: expected` buff, and an expire cycle through a spend of the
  buff's own pool.
- `EffectDef::Spend` (`{ "spend": { "resource": "fury", "amount": 2 } }`):
  an effect list takes up to `amount` of a resource where the effect
  runs, on actions, segments and procs, so a free cast (a periodic
  tick, a `delayed_cast`) can pay what it cannot as a cost. The pool is
  settled to now, then loses `min(amount, pool)`: never below 0, a no-op
  on an empty pool. Not a cost: no `spent.<resource>` stamp, no
  starvation; traced as a `Cost` change. `amount` is a literal (finite,
  `>= 0`, checked at compile) or an expression read where the effect
  runs (no `objective.<name>`; a negative value is a run error naming
  the owner, the resource and the instant). A pool of units is a compile
  error. Pinned by `tests/spend.rs` (30 from 100: one strike at 1 vs two
  at 1, 2; 250 leaves 0, strike at 4 not 19; settled 30 → 10 at 3;
  `mana / 2` twice 100 → 50 → 25; a periodic tick 85, 70, 55, 40; a
  segment 75, 50; a proc 30). SimulationCraft's Void Metamorphosis
  drains 2 Fury a tick, and Void Ray's ticks outside it cost 5.
- Sim word `overflow.<resource>`: what the most recent gain naming the
  resource lost to its cap (`amount + gain - max`, at least 0), stamped
  as the gain is applied by every action whose `gain` names it, rotation
  cast or free cast, whatever the amount; a gain into another resource
  leaves it, and it reads 0 before the first. The gaining cast's damage,
  effects and later procs read it. Pinned by `tests/overflow.rs` (+2
  against a cap of 3: 0, 10, 20, 20, 20 vs the pool's 20, 30, 30, 30,
  30; a free cast's +1 read by a later proc, coil at 2 only; an energy
  gain keeps cp's 1; Expected mode the same). SimulationCraft's Feral
  Druid: a combo point generated over the cap (Coiled to Spring,
  Overflowing Power). Only the gain's own loss counts: a cap lowered
  at the same instant is not overflow. A name `overflow.<x>` with no
  resource `<x>` stays a stat or condition. Configs that don't read it
  are unchanged.
- `GatherDef::each` (`"gather": { "fraction": 0.2, "each": true }`,
  default `false`): pay every credit at once instead of one lump when
  the buff ends. Each credit the window gathers is echoed the instant
  it is made, `fraction × credit`, credited raw to the buff (no `Plan`
  evaluation, crit or proc roll) and traced as its own `BuffDamage`; a
  window up at the horizon has already paid for what it saw. An echo is
  not a credit: no gather sums it, so echoes never feed each other.
  Both modes. Pinned by `tests/gather.rs` (six echoes of 20 at 0.5 … 3,
  120 in all; a 100 s window 300 vs the lump's 0; beside a 0.5 lump the
  lump pays 300, not 360; two echoes 120 + 60). SimulationCraft's
  residual actions (Shadow Blades', Goremaw's Bite's).
- `BankDef::tick_action` (`"tick_action": "mm_tick"`, default absent):
  an action free-cast at each of the bank's ticks, after the tick is
  settled (payout credited; next tick scheduled, or on the last tick
  the buff ended), as a periodic tick's action is: its gain, damage and
  own effects, its hit procs under `free_cast_procs`, `triggered_by`
  the buff, and a rotation decision after it. Unknown or segmented
  actions are compile errors naming the buff. Absent, ticks are
  unchanged. Pinned by `tests/bank.rs` (three ticks at 2, 3, 4 cast
  three sparks, 45 in all against 15 without the key; three proc
  stacks with `free_cast_procs`, none without; the last tick's cast
  follows the bank's expiry; a rule waiting on the spark's gain casts
  at 2). SimulationCraft's Master Marksman ticks trigger Blood
  Fletching's extra hit.
- A `gain` into a `units` pool (`"gain": { "rune": 1.0 }`; it was a
  compile error): each gained unit fills a spent unit WAITING for a
  recharge slot if there is one, else the RECHARGING unit with the least
  progress; the other recharges keep their clocks, and a full pool is
  capped. A fractional gain is a run error naming the action, the pool
  and the instant. SimulationCraft's death knight rune refunds
  (Murderous Efficiency, Runic Empowerment, Breath of Sindragosa's end)
  fill runes this way (black box: `runes: rrrdF...` debug lines). Pinned
  by `tests/resource_units_gain.rs` (a gain at 7 with recharges due at
  10 and 15 fills the 15: six full at 10, vs 15 without it; a waiting
  unit is filled before a recharge: 12 vs 20; a gain of two: 11; a full
  pool stays 6; `overflow.rune` reads the units refused, a gain of two
  into one spent: 1). Configs that compiled before are unchanged.
- `Rule::chain_if` without `Rule::chain` (it was a compile error):
  SimulationCraft's `early_chain_if` on a channel with no `chain=1`. The
  cast chains at ANY non-last boundary where `chain_if` is truthy, the
  one-segment-left boundary included, and nowhere else; where it is
  falsy the cast continues to its last landing. Everything else is a
  `chain`'s (scan, carried segments, segment words, `chain_group` —
  now allowed with `chain_if` alone — never at the horizon, no RNG
  draw, `cancelled` unchanged); `chain_if` alone with `interrupt` /
  `interrupt_if`, or on an action of fewer than 2 segments, is a
  positioned compile error. `chain` + `chain_if` is unchanged. Pinned by
  the `segments` tests in `sim::exec` (`tick` = `[0.5 → 1, 10, 100]`:
  `and(segments_remain <= 1, casts.tick <= 1)` 22 at 2 s vs unchained
  112, 223 at 3.5 s vs 133 with `chain: true`; `casts.tick == 1` 312 vs
  213 with `chain` vs 222 unchained; a `chain_group` 2011 vs 1111).
  Devastation's Disintegrate under Mass Disintegrate.
- `BuffDef::expire_action` (`"expire_action": "breath_end"`, default
  absent): an action free-cast when the buff ENDS — its last instance
  expires, or a `remove_buff` / `remove_stack` / `remove_instance` takes
  the last one — after the end's state change (a periodic buff's partial
  tick and a gather's payout first), so it reads the buff down. Not an
  end: a refresh or added stack, an instance ending while others stay up,
  an extension, the horizon. A free cast as a periodic tick's (no cost,
  cooldown or GCD; hit procs only with `free_cast_procs`), traced as
  triggered by the buff. Fails closed at compile, naming the buff: an
  unknown or segmented action, an `ev_uptime: expected` buff, and a cycle
  of expire actions ending buffs back to this one, through the action's
  own effects or, with `free_cast_procs`, its hit procs' effects and
  their immediate free casts (a proc reapplying and removing the buff
  recursed without bound in Monte Carlo). A bank buff's last tick is an
  end too: it pays, expires, casts its `tick_action` if any, then the
  expire action. SimulationCraft's
  Breath of Sindragosa (two runes at its end, however far Killing Machine
  extended it) and Enduring Strength (strength when Pillar of Frost
  ends). Pinned by `tests/expire_action.rs` (up 1 → 6: cast at 6, gains
  10 not 110, deals 100 not 200; extended by 2: at 8; removed at 2: at 2;
  refreshed at 2: at 7; two stacks, one popped: at 7, both: at 4;
  independent instances to 6 and 7: at 7 only; a 5 s fight: none; the
  proc cycles refused, their filtered and proc-less contrasts run) and
  `tests/bank.rs` (the 8.25 last tick: paid 5/3, expired, cast; with a
  `tick_action`, the tick's cast before the end's).
  `BuffDef`, `CompiledBuff` gain a public field. Configs without it are
  byte-identical.
- `BankDef::tick_scale`: an expression read at each bank tick that
  scales what the tick credits (the bank still drains `bank / n`), with
  a proc `chance`'s symbols (objectives allowed); a negative or
  non-finite value is a run error naming the buff and the tick's time,
  `0` deals nothing that tick. Absent, ticks are unscaled as before.
  Pinned by `tests/bank.rs` (`1 + stacks.m` with `m` up to 3.5: ticks
  10/3, 10/3, 5/3, 25/3 in all, against 10 with `m` up throughout and 5
  without the key; `buff_remaining.m` 9, 8, 7 × 5/3 = 40; a 0 scale
  drains without dealing). SimulationCraft's residual DoTs (Burning
  Blades) read their tick multipliers at the tick.
- `ResourceDef::units` (`"rune": { "max": "6", "regen_per_sec": "(1 +
  haste / 100) / 10", "units": { "concurrent": 3 } }`, default absent): a
  pool of discrete recharging units, a death knight's runes. The sim word
  reads the full units; each spent unit recharges on its own clock at
  `regen_per_sec` (progress per second) when fewer than `concurrent`
  recharge, else waits for a slot; a rate change rescales every
  recharge's time left; a starved cast waits for the k-th completion;
  the pool is capped while every unit is full. `initial` units start
  full, the rest recharging or waiting. Fails closed on `concurrent: 0`,
  an unknown key, a `gain` into the pool or a `tick_objective` `per` it
  (compile), and on a fractional `max`, `initial` or cost and a `max`
  that changes (run, naming the resource). Pinned by
  `tests/resource_units.rs` (two spent together come back together:
  spends at 0, 1, 2, 10, 20, 21 vs 0, 1, 2, 10, 11, 12, 20, 21, 22 with
  six at once; doubled rate at 4 brings the pair back at 7 vs 10; full
  units traced 4, 2, 0, 0, 1, 0; capped 15 s vs 5 s; Expected mode the
  same). `ResourceDef`, `CompiledResource` gain public fields;
  `UnitsDef` is new. Configs without it are byte-identical.
- `EffectDef::RemoveInstance` (`{ "remove_instance": { "buff":
  "lesser_ghoul", "rank": -1 } }`): end ONE chosen instance of an
  `add_independent` buff, by its rank in expiry order — `1` the
  earliest-expiring (exactly `remove_stack`), `2` the next, `-1` the
  latest, `-2` the one before; ties in application order. A rank past
  the live instances is a no-op; the last instance ends the buff as
  `remove_buff` does; a per-instance periodic clock stops with its
  instance. Other policies and `rank: 0` fail closed at compile, naming
  the owner. SimulationCraft's Army of the Dead dismissing every other
  live lesser ghoul needs it. Pinned by `tests/remove_instance.rs`
  (four 10 s instances from 0..3, cut at 4: rank 2 → expiries 10, 12,
  13 and 6 pulses not 8; rank -1 → 10, 11, 12; rank 1 = remove_stack).
- `PeriodicDef::ticks` and `PeriodicDef::last_action` (`"periodic": {
  "action": "fel_firebolt", "period": "2 / haste", "per_instance": true,
  "ticks": 6, "last_action": "fel_firebolt_last" }`, default absent = no
  budget): a per-instance clock's tick budget. Each instance counts its
  own ticks; at the `ticks`-th it free-casts `last_action` (or `action`)
  and then ends as a removal of it would: no partial tick, and on the
  buff's last instance its `expire_action`. An expiry first ends it as
  before, except that a budget tick due at the expiry's instant is a
  whole tick (it counts, and the last casts `last_action`), with or
  without `partial`. More than 10 000 of one buff's budgets ending at one
  instant (a budget end re-applying the buff with a `first` of 0) is a
  run error naming the buff and the instant. A pet that casts a fixed number of times and leaves
  (SimulationCraft's Wild Imp: six bolts, dismissed at the sixth).
  Compile errors naming the buff: `ticks` without `per_instance`, `ticks:
  0`, `last_action` without `ticks`, an unknown or segmented
  `last_action`. Pinned by `tests/periodic_ticks.rs` (period 2, ticks 3:
  2, 4, 6 then gone, 350 vs 1000 unbudgeted; `last_action` 1250; two
  instances each their own count, one `expire_action`; Expected mode the
  same; a 6 s window's last tick at its expiry still `fade`, 1250; the
  `first: 0` resummon loop fails, `first: 1` runs, 3000). Configs that compiled before are unchanged.
- `PeriodicDef::first` (`"periodic": { "action": "magus_bolt", "period":
  "2 / haste", "first": 1.0 }`, default absent = one period): seconds
  from a clock's start to its first tick, read once at the start (the
  buff, or with `per_instance` the instance, already up); later ticks
  are one `period` apart. Finite and `>= 0` or a run error naming the
  buff and the instant; `0` ticks at the start instant after the
  application's transaction. With `partial`, an expiry before the first
  tick pays `(now − start) / first`. A summoned pet whose first attack or
  spell comes off-phase from its swing. Pinned by `tests/periodic_first.rs`
  (5 s, period 2, first 0.5: 0.5, 2.5, 4.5 and a quarter at 5 = 325 vs
  250; per instance 650 vs 500; first 0: 350; first 8: 62.5). Configs
  that compiled before are unchanged.
- `PeriodicDef::per_instance` (`"periodic": { "action": "pet_melee",
  "period": "2 / (1 + haste / 100)", "per_instance": true }`, default
  `false`): one tick clock per instance of an `add_independent` buff, a
  summoned pet each of whose attacks is a tick, several alive at once.
  Each clock starts at its instance's application, reads `period` after
  each of its own ticks, and stops when that instance ends (expiry,
  `remove_stack`, `remove_buff`, eviction at the cap); with `partial`
  each EXPIRY pays its own partial tick, a removal or eviction none.
  Fails closed on any other `on_reapply` (compile). Pinned by
  `tests/periodic_per_instance.rs` (pets at 0 and 1 for 5 s, period 2:
  2, 3, 4, 5, 5, 6 = 500 vs one shared clock's 2, 4, 6 = 300; a removal
  at 3.5: 350; an eviction at one stack: 250; Expected mode 500).
  `PeriodicDef`, `CompiledPeriodic` gain a public field. Configs without
  it are byte-identical.
- `ActionDef::swing_hold` (`"swing_hold": "push"` or `"skip"`, default
  absent): how a rotation cast holds the `swings` timers. `push` (needs
  a `cast_time`) delays every pending swing by the cast time at the
  cast's start, its period unchanged; `skip` (needs `segments`) makes a
  swing coming due while the channel is in flight, short of its last
  landing, not land (no free cast, no procs), its clock restarting one
  period from the due time. Free casts and in-cast casts never hold; a
  cancel ends the hold. Both modes. Fails closed on the wrong cast shape
  (compile, naming the action). Pinned by `tests/swing_hold.rs` (a
  1.5 s push at 0 moves 0.5, 2.5, 4.5, 6.5 to 2, 4, 6: 300 vs 400; a
  0–3 s skip channel loses 0.5 and 2.5: 200 vs 400; a swing due at a
  non-last landing is lost, one at the last landing lands).
  SimulationCraft's Demon Hunter: The Hunt pushes the autos, a swing due
  during Eye Beam is lost.
- `extend_buff` effect (`{ "extend_buff": { "buff": "dawnlight",
  "by": 0.3 } }`, on actions, segments and procs): pushes every live
  instance's expiry out by `by` seconds without reapplying (no
  `on_reapply`, no re-capture, no reaction delay); a no-op on a buff
  that is down. Traced as `BuffChange::Extended`. Fails closed on an
  unknown buff, a negative or non-finite `by`, an `ev_uptime: expected`
  or bank target; EV refuses a proc-fired extension of a buff a sim
  expression reads, as it does a proc removal (that message now says
  "removed or extended"). Pinned by `tests/extend_buff.rs` (800 vs 700
  at `by: 0`; independent instances all move, uptime 5.5/8 vs 4.5/8;
  a proc chain 1400 in EV and Monte Carlo vs 900); a unit test pins
  one live `BuffExpire` after repeated extensions. SimulationCraft's
  Endless Gleam (Dawnlight +0.3 s per Final Verdict).
- `BuffDef::gather` (`"gather": { "fraction": 0.2, "exclude": ["melee"] }`,
  default absent): damage gathered while the buff is up — every action
  landing, `tick_objective` and bank tick, and other gathers' payouts,
  except the sources in `exclude` — and dealt as one payout of
  `fraction × sum` the instant the buff ends (expiry, `remove_buff`, last
  `remove_stack`), credited to the buff and traced as `BuffDamage`. A
  window still up at the horizon pays nothing; a cast's own damage is
  measured before its effects apply the buff. Needs `max_stacks: 1`,
  `refresh`, no `tick_objective`/`bank`, a discrete uptime, a finite
  `fraction >= 0` and known `exclude` names (all fail closed, naming the
  buff). Both modes. Pinned by `tests/gather.rs` (120 = 0.2 × six hits
  in a 3.5 s window, 60 with the swings excluded; 70 from 350 of ticks;
  a removal paying 40 early; two windows paying 20 each). SimulationCraft's
  Execution Sentence.
- `SwingDef::replace` (`"swings": { "mh": { "action": "melee",
  "period": "3.6 / (1 + haste / 100)", "replace": { "action":
  "dual_threat", "chance": "0.3" } } }`, default absent): another attack
  takes a swing's place at a chance, SimulationCraft's Dual Threat. At
  each swing the chance (an expression, finite and in `[0, 1]`, else a
  run error) is rolled on the swing's own random stream; on a success
  the swing free-casts the replacement instead of its action, never
  both. Monte Carlo only (`Mode::Expected` refuses it, naming the
  swing). Fails closed on an unknown (did-you-mean) or segmented
  replacement. Pinned by `tests/swing_replace.rs` (chance 1: kicks at 0,
  2, 4, 900 vs 300; a chance reading a buff up 0.5 → 3 replaces only the
  swing at 2, 500; chance 0.3 over 1000 swings: exclusive, 255–345
  kicks on three seeds; a chance-0 replacement leaves sampled crits
  unchanged). `CompiledSwing` gains `replace` (`CompiledSwingReplace`).
  Configs without it are byte-identical.
- `SwingDef::buff` (`"swings": { "beast": { "action": "beast_melee",
  "period": "2 / (1 + haste / 100)", "buff": "dire_beast" } }`, default
  absent): a buff-gated swing, a summoned pet's melee. The swing is idle
  until the buff goes up, lands `start` seconds after that (at once by
  default), then every `period` while the buff stays up, and stops when
  it falls; the next time the buff goes up starts a fresh clock. A
  reapplication of the live buff keeps the clock; a swing due at the
  instant the buff falls doesn't land. Checked after every queue event
  and decision, where a period change rescales. Fails closed on an
  unknown buff (did-you-mean) or an `ev_uptime: expected` one (compile).
  Pinned by `tests/summon_swing.rs` (a summon at 1 for 5 s: 1, 3, 5 vs
  ungated 0, 2, 4, 6; start 0.5 → 1.5, 3.5, 5.5; the fall at 4.5 or 5
  cancels the swing at 5, the fall at 6.5 doesn't; a refresh that moves
  the fall onto a queued swing: 1, 3 vs 1, 3, 5; re-summons 1, 3, 4.5,
  6.5 vs a running clock's 5, 7; Frenzy 1, 2, 3, 4, 5; Expected mode
  450). `CompiledSwing` gains `buff`. Configs without it are
  byte-identical.
- Channel chains on rotation rules: `chain` (SimulationCraft's
  `chain=1`), `chain_if` (`early_chain_if`) and `chain_group` (default
  off). At a chaining cast's last non-last boundary — or any earlier one
  where `chain_if` holds — the rotation is scanned as a decision would,
  down to the chain set (the rule, or its group); when the first
  eligible rule casts an action of the set (by action: another line
  casting the same channel counts) it begins at once under the set's
  rule naming it (any other action means no chain), and its cast lands
  its own segments, then one
  copy of its LAST segment per unlanded segment of the cut cast (the
  channel's remaining ticks roll into the recast). Not a cancel
  (`cancelled` does not rise); traced as `cast_chained`. Never at the
  horizon; draws no RNG. `chain_if` / `chain_group` without `chain`, a
  chaining action with fewer than 2 segments, and `chain` with
  `interrupt` fail closed at compile. Pinned by the `segments` chain
  tests (drip `[0.25 → 100, 1.0 → 100, 1.0 → 300]`, weight 5: chained
  900 vs 1100; gated 1050 with the carried copy; early 800; group 450 vs 650;
  a ready higher rule blocks it, 1100 vs 950; a higher line casting the
  same action does not, 900 vs 1100).
  Configs that compiled before are unchanged.
- `BuffDef::periodic` (`"periodic": { "action": "agony_tick", "period":
  "1.6 / (1 + haste / 100)", "partial": true }`, default absent):
  discrete ticks while a buff is up — a WoW DoT whose every tick is a
  hit that crits, procs and makes resources, or a guardian whose every
  attack is a tick. Each tick free-casts the action (gain, damage, own
  effects, and its hit procs under `free_cast_procs`), traced with the
  buff as `triggered_by`; the rotation decides after each. The clock
  starts when the buff goes up (first tick one period later), runs
  through reapplications, and stops when the window closes. The period
  is evaluated at the start and after each tick and never rescales a
  pending tick. With `partial`, an expiry (not a removal) pays a last
  tick while the buff is still up, its damage scaled by the share of a
  period since the last tick. Fails closed on an unknown or segmented
  action, a bank or `ev_uptime: expected` buff, a bad period expression,
  an unknown key (compile), and a period not finite and > 0 (run,
  naming the buff and the instant). Pinned by `tests/periodic.rs` (5 s
  at period 2: 2, 4 = 200, with `partial` + 50 at 5; a reapplication at
  3 for 4 s: 2, 4, 6 + 50 at 7 = 350; haste at 1: 2, 3, 4, 5, 6 + 50 =
  550 vs 325; a removal at 3: one tick, a fresh clock at 3.5: 5.5, 7.5
  + 50 at 8.5; an expiry stops the clock: 7.5, 9.5 after a reapplication
  at 5.5; procs at crit 100: 3 shards; EV 250). `BuffDef`,
  `CompiledBuff` gain a `periodic` field; `PeriodicDef` and
  `CompiledPeriodic` are new. Configs without it are byte-identical.
- `on_reapply: "add_async"` (`ReapplyPolicy::AddAsync`): asynchronous
  stacks, SimulationCraft's term (WoW Retribution's Judgment debuff).
  Applications add instances with their own expiry, as
  `add_independent`, but a `remove_stack` SPENDS a stack without ending
  any window: the live count is `instances − spent`, and it is what
  `stacks.<buff>`, the per-stack fold, a live `tick_objective`,
  `avg_stacks`, the trace and the cap read. Each expiry drops the count
  by one; when it reaches 0 (spends or expiries) the buff ends whole,
  its remaining timers cleared and `spent` reset, as `remove_buff`
  does. At the cap the earliest-expiring window is evicted for the new
  one, as `add_independent`. Fails closed at compile with a snapshot
  `tick_objective` (naming the buff); `ev_uptime: expected` and `bank`
  reject it like every stacking policy. Pinned by
  `tests/async_stacks.rs` (2 per application, 18 s: stacks 2, 1, 3, 1
  at 18, 0 at 23, tick 500 vs `add_independent`'s 2 at 18 and 550;
  both spent → ends at 2, the t=18 timers never fire; the cap at 3
  ends the buff at 12 vs 13; `remove_buff` resets `spent`). Configs
  without it are unchanged.
- `SimDef::swings` (`"swings": { "mh": { "action": "melee", "period":
  "3.6 / (1 + haste / 100)", "start": 0.0 } }`, default empty): swing
  timers, a melee auto-attack's clock. Each free-casts its action every
  `period` seconds from `start` (gain, damage and own effects, and its
  hit procs under `free_cast_procs`), beside the rotation, which decides
  after each swing. The period is re-evaluated after every event and
  every decision; when it changes the time left is rescaled by
  `new / old` (a haste gain mid-swing brings the swing in). The cast is
  traced with the swing as `triggered_by`; a swing may not share a
  proc's name. Fails closed on an unknown or segmented action, a bad
  period expression, a `start` not finite and >= 0, an unknown key
  (compile), and a period not finite and > 0 (run, naming the swing and
  the instant). Pinned by `tests/swing.rs` (0, 2, 4, 6 at period 2;
  start 0.5; the horizon swing; Frenzy at 1 → 0, 1.5, 2.5, 3.5, 5, 7
  vs 0, 2, 4, 6; Frenzy from an instant decision at 2 → 3 vs 4; a
  swing's gain decides a 10-rage dump at 2 and 6; `free_cast_procs`
  1000 vs 600; Expected mode, two timers, 900). `SimDef`, `SimPlan`
  gain public fields; `CompiledSwing` is new. Configs without it are
  byte-identical.
- `ResourceDef::initial` (`"initial": "0"`, default absent = start
  full): the amount a pool holds when the fight starts, an expression
  over stats and conditions read once after the initial fold (Rage
  starts empty). Fails closed on a bad expression (compile) and on a
  value not finite and in `[0, max]` (run, naming the resource). Pinned
  by `tests/resource_initial.rs` (initial 0: spends at 2, 4 vs full: 0,
  0, 2, 4; `start` = 40: 1, 2, 4). `ResourceDef` and `CompiledResource`
  gain public fields. Configs without it are byte-identical.
- The sim word `spent.<resource>`: what the most recently started
  rotation cast paid of the resource, stamped at cast start for every
  resource (0 where the cast's cost names none of it, and before the
  first cast; free casts never stamp it). A finisher spending every
  combo point reads it for its damage, its buffs' durations and its
  gains. Pinned by `tests/spent.rs` (spends of 2, 3, 4 deal 20, 30, 40
  and set durations ending at 4, 8, 13; the pool itself reads 0 after
  payment; a non-paying cast reads 0; Expected mode the same).
  Mutation-checked (the zeroing and the stamp each fail a pin). The slot
  layout gains a range before `objective.<name>`; `SimPlan` gains
  `spent_base`. Results of configs that don't read it are unchanged.
- Proc clocks, the sim words `since_roll.<proc>` and
  `since_fire.<proc>`: seconds since the proc's `chance` was last
  evaluated for a roll (past its filter and ICD) and since it last
  fired, from the fight's start before the first; what a
  real-procs-per-minute chance with bad-luck protection reads. Stamped
  in both modes (a roll right after its own chance is read; a fire
  before its effects). Pinned by `tests/proc_clocks.rs` (`since_roll >=
  2` fires at 5 of rolls 1, 2, 5, 6; `since_fire >= 2` at 2 and 5; a
  later proc of the cast reads 0; Expected mode 2, 6 / 5). The slot
  layout gains two ranges before `objective.<name>`; `SimPlan` gains
  `since_base`. Results of configs that don't read them are unchanged.
- `Rule::interrupt_immediate` (default `false`): the cancel scan tests
  the higher rules with the GCD lock ignored (cooldown and cost still
  apply), so a cut can land while the lock runs; the next cast waits
  for it (SimulationCraft's `interrupt_immediate`). Requires an
  interrupting rule and `defaults.interrupt_before_landing`, else a
  compile error. Pinned by `interrupt_immediate_cuts_inside_the_gcd_lock`
  (1100, 2 cuts / 1400, none without it) and
  `interrupt_immediate_fails_closed_without_its_preconditions`.
- `SimDefaults::interrupt_before_landing` (default `false` = the check
  after the landing, unchanged): a channel's player cancel is checked
  BEFORE each non-last segment lands, against the state that segment
  lands into (`segments_done` one lower). A cut lets the segment land in
  full, then ends the cast, and the run loop's ordinary decision picks
  the next cast afresh rather than the rule that decided the cut
  (SimulationCraft decides a channel's interrupt at a tick before that
  tick's impact). Pinned by
  `interrupt_before_landing_reads_the_pre_landing_state` (1250 before /
  1400 after) and `a_cut_before_landing_redecides_after_the_landing`
  (1400, jab 2 casts; beginning the pre-landing winner instead gives
  1250).
- `ReactionDef::gains` (`"reaction": { ..., "gains": "each" }`, default
  `"restart"`): under `each` every gained stack is perceived its own
  delay after its gain, so a stream of gains no longer keeps restarting
  the reaction (`react.<buff>` reads `min(live, seen + gains whose delay
  ended)`); a loss drops the pending stacks it took at the next gain; a
  `seen` gain perceives the live count. Pinned by `tests/react.rs`
  (stacks at 0, 0.4, 0.8 seen at 0.5 / 0.9 / 1.3 vs 1.3 / 1.3 / 1.3
  restarting; one draw per stack of a multi-stack gain). Configs without
  it are byte-identical.
- `SimDefaults::channel_lag` (`"channel_lag": { "mean": 0.25, "stddev":
  0.06 }`): after a segmented cast lands its last segment no rule may
  start for `max(0, Normal(mean, stddev))` seconds (exactly `mean` in
  EV, its own RNG stream in Monte Carlo); a cancelled channel and an
  unsegmented cast pause nothing; the GCD runs on through it. Pinned by
  `tests/channel_lag.rs` (next at 1.25 vs 1.0; 1.5 vs 1.75 against a
  1.5 GCD; 4000 draws: mean 0.25, sd 0.06). Configs without it are
  byte-identical (no draw).
- `ActionDef::free_cast_procs` (`"free_cast_procs": true`, default
  `false`): a free cast of the action (`cast_action` or
  `delayed_cast`) samples its crit in Monte Carlo like a landing (its
  damage and bank deposits by the drawn outcome) and, after its
  effects, rolls the `on_hit`, `on_crit` and `on_non_crit` procs that
  consider it. Such procs may not cast (compile error: no chaining); a
  per_hit action measuring 2+ hits and `Mode::Expected` are run errors.
  Pinned by `tests/free_cast_procs.rs` (crit 100: 2000 vs 1200 off,
  marks at 1, 2, 3; crit 0: on_non_crit and on_hit 1000 vs 600; a
  delayed cast rolls at its landing, 1600 vs 1000). Configs without it
  are byte-identical (no RNG draw).
- `SimDefaults::settle` (`"defaults": { "settle": true }`, default
  `false`): decide once per instant, after every queue event at that
  time has resolved, so the rotation never sees two coincident events
  half-applied (two projectiles landing together, two buffs expiring
  together), as SimulationCraft resolves both before its next action.
  Events a decision schedules at the same instant resolve and decide in
  turn; the horizon instant decides nothing. Pinned by
  `tests/settle.rs` (two 2 s buffs expiring together: a probe wanting
  only one of them gone fires at 2 for 100 without it, never with it;
  one wanting both gone fires at 2 either way). Configs without it are
  byte-identical.
- `Trigger::OnStart` (`"trigger": "on_start"`): a proc that rolls once
  per ROTATION cast at its start — after cost, cooldown and GCD are
  committed (and `CastStarted` traced), before `cast_time`, segment 0,
  the `cast_start` snapshot or an instant landing — so its fire is
  visible to that cast's own damage (SimulationCraft's Fired Up).
  Cast-shaped like `on_cast` (EV weight 1, damage-less actions qualify,
  `rolls` ignored); free casts roll no procs. Pinned by
  `tests/on_start.rs` (instant zap 200 vs `on_cast` 100; mark up
  during the cast; `cast_start` snapshot 200 vs 100; chance
  `casts.bolt == 0` read at the start; ICD 800 vs 700; free casts
  silent). Configs without it are byte-identical.
- `BankDef::impact_scale` (`"impact_scale": "<expr>"`, default absent):
  a travelling cast's deposit into that bank moves from its landing to
  its impact, as `amount × scale(impact) / scale(landing)`, made before
  the impact's hit procs roll; non-travelling and free casts are
  unchanged. Fails closed on a bad expression (compile) or a landing
  value not finite and > 0 / a non-finite impact value (run). An impact
  past the horizon deposits nothing. Pinned by `tests/bank.rs` (5 × 2/1
  = 10 at the impact, ticks 4/5/6, vs 5 at the landing, ticks 2/3/4).
  `BankDef`, `CompiledBank` and `SimPlan` gain public fields.
- `SimDefaults::reaction` (`"defaults": { "reaction": { "mean": 0.42,
  "stddev": 0.06, "tail": 0.1 } }`, default absent) and the rule symbol
  `react.<buff>`: a buff's stack count as the player perceives it —
  SimulationCraft's `buff.X.react`. Each stack GAIN of a buff some
  `react.<buff>` reads draws a delay `max(0, Normal(mean, stddev)) +
  Exponential(mean = tail)` (Monte Carlo, from a per-buff split stream;
  `Mode::Expected` uses `mean + tail` and draws nothing); until it
  passes, `react.<buff>` reads the count from before the gain. A gain
  while a reaction is pending restarts it (fresh draw) and keeps the
  earlier perceived count; a loss is seen at once (the perceived count
  never exceeds the live one, and lowers the count a pending reaction
  falls back to); a refresh that leaves the count alone does nothing.
  The rotation is re-decided exactly when a reaction ends (a new
  rest-class queue event; one superseded by a restart decides nothing),
  idle, in the GCD lock, or mid-cast for a `while_casting` rule. Legal
  only in a rule's `when`/`interrupt_if`; reading it elsewhere, without
  the block, or of an `ev_uptime: expected` buff fails closed, as do
  non-finite or negative numbers, an identically-zero delay and unknown
  keys (`stddev`/`tail` default 0). Pinned by `tests/react.rs` (a 0.5s
  delay starts the gated rule at exactly 0.5 while idle and mid-cast;
  restart 0.5 → 0.9 → 1.3; EV 0.375 + 0.125 = 0.5; the MC mean delay
  0.52, and 0.3197 where half the normal draws clamp), each pin
  mutation-checked. A SimDef without the block has the same slot
  layout, events and draws (`diablo4_rotation` byte-identical).
  `SimDefaults` and `SimPlan` gain public fields (`reaction: None` in a
  Rust `SimDefaults` literal).
- `ProcDef::seen` (`"seen": "<expr>"`, default absent): when it holds
  (nonzero) at a firing, every stack gain that firing's own
  `apply_buff` effects make on a `react.<buff>`-tracked buff is
  perceived at once — no reaction delay drawn (the buff's reaction
  stream is untouched), no wake, and a pending reaction ends. Evaluated
  per firing, before its effects, against the live state (a travelling
  cast's impact when the proc rolls there), with `chance`'s symbols and
  legality; no RNG in either mode. For a spell-level guaranteed crit
  (`"1"`) or a crit-forcing window (`"buff.firestarter"`). Without
  `defaults.reaction` it is a compile error; action-effect gains keep
  the delay. Pinned by `tests/react.rs` (seen 0 vs 0.5; per-firing
  `casts.zap >= 2` 1 vs 1.5; pending reaction ended 0.2 vs 0.7; impact
  `time >= 0.3` 0.3 vs 0.8; same-batch fire 0 vs 0.5; no stream draw),
  mutation-checked. `ProcDef` and `CompiledProc` gain public fields
  (`seen: None` in a Rust `ProcDef` literal).
- `BuffDef::bank` (`"bank": { "objective": …, "period": … }`, default
  absent): a rolling damage BANK — WoW's Ignite. Every damaging landing
  deposits `hits ×` the named `Plan` objective, from the same evaluation
  as its damage (Monte Carlo: the same sampled events, so a crit doubles
  its deposit; per-hit sampling sums each hit's own draw; a free cast
  deposits its expected value, like its damage). The bank pays
  `bank / ticks left` every `period` seconds on a clock anchored at the
  first deposit; a later deposit adds to the bank and pushes the window
  out to the first tick at or after `now + duration` (never earlier), so
  between deposits every tick is equal. The last tick empties the bank
  and ends the buff; a tick past the horizon is never paid, so what is
  still banked at the end is lost. Ticks are traced as `BuffDamage` and
  credited to the buff's `damage`. Pinned by `tests/bank.rs` (a
  hand-worked 10s schedule: 13.125 paid, 6.875 left banked), each pin
  mutation-checked. Fails closed at `sim::compile` unless `max_stacks`
  is 1 with `refresh`, there is no `tick_objective`, no effect applies or
  removes the buff, the objective exists, `period` is finite and `> 0`,
  and the `Plan` has at most one branched stage; `Mode::Expected`
  refuses a SimDef with a bank. `BuffDef` and `CompiledBuff` gain public
  fields, so a Rust struct literal needs `bank: None`.

## [0.14.0] — 2026-11-30

**Independent hits per sampled interval.** A sampled tick can stand for
several hits that each roll their own crit (`sample.count`), and
`per_hit` crit sampling evaluates each crit mask once per cast.
Expected value is unchanged bit for bit.

### Added
- `TickSample::count` (`"sample": { …, "count": n }`, default absent =
  one hit; a number or sim expression): in Monte Carlo each interval of
  a sampled tick is `n` INDEPENDENT hits sharing its damage equally —
  `n` minions attacking in step, each rolling its own crit. The interval
  draws `n` uniforms from the buff's own stream, counts the `k` below
  `c`, and weights the live tick by `((n − k) + k m) / n / (1 + c (m −
  1))`: the mean of `n` single-hit weights, so the mean is still the
  unsampled tick by construction and an interval's variance is `1 / n`
  of one hit's (pinned: `count: 4` halves the sd, `7.91` against
  `15.81`). Absent and `count: 1` are the single hit draw for draw
  (byte-identical reports, pinned), and `Mode::Expected` still never
  reads `sample`. Read with the other fields at each refold; a new count
  applies from the next interval, or at once when read before any of
  the current interval has run (so the first interval already has its
  `n` draws). Fails closed unless a whole number from 1 to 10000.
  `TickSample` gains the public field, so a Rust struct literal needs
  `count: None`.

### Changed
- **`crit_rolls: "per_hit"` Monte Carlo evaluates each crit mask once
  per cast.** A cast's `n` per-hit samples share one measured world, and
  with one branched stage a sample's value depends only on its mask, so
  the executor now draws each sample's mask exactly as before (one
  uniform per event, in event order) and evaluates the plan only for a
  mask not yet seen in that cast: at most `2^events` evaluations instead
  of `n` (`Plan::evaluate_phase_sampled_repeat`; other shapes still
  evaluate every sample). Bit for bit and draw for draw the old loop
  (pinned against `n` separate evaluations over 40 seeds × 1–9 draws,
  generator state included; `diablo4_rotation` output byte-identical).
  A consumer splitting a hit into one sample per minion (13 per hit)
  stays near the cost of one.

## [0.13.0] — 2026-11-30

**In-cast actions and decision polling.** An instant, off-GCD action can
begin while another cast is in flight (SimulationCraft's
`use_while_casting`), and the rotation can re-decide on a fixed interval
while the actor is busy, so a rule can react to time passing inside a
cast or the GCD lock.

**Delayed free casts and single-stack removal.** A proc can free-cast
an action seconds later (a projectile's travel, a meteor's fall),
measured in the world where it lands, and an effect can spend one stack
of a buff instead of all of them.

**Projectile travel.** An action's hit procs can roll at its impact,
seconds after it lands, in the world the impact lands in.

**Action queue.** A higher-priority rule coming off cooldown within a
short window holds the rotation instead of letting a lower rule start,
the way SimulationCraft waits for it.

**Ticks per resource held.** A buff's tick can scale with a resource's
amount over time ("X per second per charge held"), so a config can price
what a pool holds across the fight, not only at an instant.

**Sampled ticks.** In Monte Carlo a buff's tick can arrive as discrete
hits, one per interval, each rolling its own crit, so a pet's or
minion's damage carried by a live tick gets a spread (EV is unchanged).

### Added
- `TickObjective::sample` (`"tick_objective": { "objective": …,
  "sample": { "interval": …, "crit_chance": …, "crit_multiplier": … } }`,
  default absent = never sampled; `TickSample`, all three required,
  numbers or sim expressions): in Monte Carlo the buff's tick is one HIT
  per `interval` seconds of its live time, each rolling its own crit. The
  objective stays the EXPECTED rate; interval `k` draws `u` and credits
  the live tick's damage over it × `(u < c ? m : 1) / (1 + c (m − 1))`,
  whose mean is exactly 1, so the MC mean equals the unsampled tick by
  construction (per phase too). The clock starts with the buff on a
  fresh roll, survives reapplications and refolds, and is discarded when
  the buff falls off; it advances in fractions, so a mid-interval
  `interval` change finishes the remaining fraction at the new length. A
  partial last interval (horizon, expiry) credits its fraction with its
  own roll. The fields are read at each refold of the tick rate (plain
  effective build, `objective.<name>` legal); `crit_chance` is clamped to
  `[0, 1]`, `interval` and `crit_multiplier` must be `> 0` (fail closed).
  One roll per interval stands for every stack / snapshot instance. Each
  sampled buff draws from its OWN stream split off the iteration's
  generator without advancing it, so no other draw (crit masks, proc
  rolls) moves: every report field but that buff's damage and the totals
  it feeds is the unsampled run's. `Mode::Expected` never reads `sample`
  (bit-identical, fields unevaluated). A sampled hit fires no proc.
  `sample` with `per` is a compile error. Pinned by
  `tests/sampled_tick.rs` (13 tests); the lexicon gains a
  `tick_objective.sample` entry.
- `TickObjective::per` (`"tick_objective": { "objective": …, "per":
  "<resource>" }`, default absent = unscaled): the buff's tick rate, in
  any of its modes (live × stacks, snapshot sum, EV `expected` × `P`), is
  multiplied by the resource's current amount at every instant — the
  bare-name word's reading, `min(amount + regen × dt, max)` — and
  integrated EXACTLY over the pool's piecewise-linear course (trapezoids
  while regenerating, flat at the cap, jumps at costs and gains). It
  never changes a decision, an RNG draw or the event order, only that
  buff's tick damage. Both modes integrate their own run's trajectory
  (EV: the accumulator timeline its costs and `when` already read). With
  a rate of `1` the buff ticks the amount's time integral, so `damage /
  live time` is the mean amount held. `per` must name a resource (a
  compile error with a did-you-mean). Pinned by `tests/resource_tick.rs`
  (7 tests), and the lexicon gains a `tick_objective.per` entry.
- `SimDefaults::queue_window` (default absent = no queueing; a finite
  number `> 0`, read at compile time): at a decision outside a cast, a
  rule whose `when` holds and whose cooldown and cost are both ready
  within `queue_window` seconds stops the scan — no lower rule is cast —
  and a wake is scheduled for it. The GCD lock alone never queues, a
  never-payable cost never queues, and every decision while waiting
  scans afresh (so a gain during the wait releases it early). Pinned by
  `tests/queue_window.rs`.
- `ActionDef::travel` (default absent = `0` = no travel; a literal,
  finite, `>= 0`): the cast's `on_hit`, `on_crit` and `on_non_crit`
  procs roll `travel` seconds after it lands, against the crit outcome
  sampled at the landing; damage, `gain`, the action's effects and its
  `on_cast` procs stay at the landing. The impact is its own event in
  the rest class under `completions_first`, and one past the horizon
  never happens. Monte Carlo only: `Mode::Expected` refuses a plan with
  travel, and a segmented action with travel is a compile error.
- `EffectDef::DelayedCast` (`{ "delayed_cast": { "action": "comet",
  "after": 2.0 } }`, proc-only like `cast_action`): the free cast runs
  `after` seconds (a literal, finite, `>= 0`) after the proc fires, as
  its own event in the rest class under `completions_first`; it bumps
  `casts.<action>` at the landing, and a landing past the horizon never
  happens. `SimPlan::delayed_casts` holds the compiled entries
  (`CompiledEffect::DelayedCast` indexes it).
- `EffectDef::RemoveStack` (`{ "remove_stack": "charge" }`, on actions,
  segments and procs): ends the one live instance that would expire
  first; on the last one it is `remove_buff`. Every `remove_buff` guard
  applies (EV refuses a proc that spends a buff a rule reads; an
  `ev_uptime: expected` buff cannot lose one). A `BuffChanged` event
  reports it as `removed` with the stacks left.
- `Rule::while_casting` (default `false`): mid-cast decisions scan only
  these rules; the action must be instant, unsegmented and off the GCD,
  and runs its whole cast pipeline without disturbing the cast in
  flight (its cost, cooldown, completion and `cast_start` snapshot).
- `SimDefaults::poll` (default absent = no polling): seconds between
  decisions while a cast is in flight (when a rule is `while_casting`)
  or the GCD lock is held. Polls draw no RNG.
- Sim words `gcd_remaining`, `cast_remaining` (reserved), and ranges
  `casting.<action>`, `prev_gcd.<action>`, appended after the segment
  words (the objective region moves up).

### Changed
- `Rule` has a new public field, so struct literals need
  `while_casting: false`. Configs that name none of the new keys run
  byte-identically.
- `ActionDef` and `CompiledAction` have a new public field (`travel`),
  so struct literals need it.
- `EffectDef` and `CompiledEffect` gain a variant (both are
  `#[non_exhaustive]`).
- `TickObjective` has a new public field (`per`), so struct literals need
  `per: None` (`TickObjective::live` / `snapshot` set it; `.per(name)`
  sets it). `CompiledTick` gains `per` (it is `#[non_exhaustive]`). The
  object form now omits `snapshot` when it is `false`; a tick with
  neither still serializes to the bare name.
- `TickObjective` also gains `sample` (struct literals need `sample:
  None`; `.sampled(TickSample { … })` sets it) and NO LONGER implements
  `Eq` (only `PartialEq`), since `TickSample` holds `NumOrExpr`s.
  `CompiledBuff` gains `tick_sample: Option<CompiledTickSample>` (both
  `#[non_exhaustive]`).

### Browser integration

Install the browser bindings from the GitHub release:

```sh
npm install https://github.com/benjamin-small/rpg-theorycraft-engine/releases/download/v0.13.0/rtce-wasm-0.13.0.tgz
```

The package includes the Wasm module, its JavaScript bindings, and TypeScript
declarations.

## [0.12.0] — 2026-11-28

**Simulation event streams.** Capture one deterministic or sampled fight
as it runs. Use a Rust callback, stream JSON Lines from the CLI, or send
individual Wasm events to a browser UI from a Web Worker. The selected
timeline and the final simulation report are available separately.

### Added
- **Simulation event stream.** `sim::run_with_events` streams the resolved
  events of one expected-value timeline or one selected Monte Carlo iteration.
  The CLI's `simulate --events` flag streams JSON Lines, and the Wasm bindings
  can deliver one event per callback or return a JSON array alongside the
  report. The browser Worker example exposes individual events as an
  asynchronous `ReadableStream`. Records include source and target IDs
  where attributable, and the TypeScript event and stream types accept
  implementation-specific schemas.
- The browser tutorial shows the engine's actual events and timestamps in
  the terminal for simulation lessons, including in the standalone build.

### Browser integration

Install the browser bindings from the GitHub release:

```sh
npm install https://github.com/benjamin-small/rpg-theorycraft-engine/releases/download/v0.12.0/rtce-wasm-0.12.0.tgz
```

The package includes the Wasm module, its JavaScript bindings, and TypeScript
declarations. See the [streaming UI example and event schema](https://github.com/benjamin-small/rpg-theorycraft-engine/blob/v0.12.0/docs/CLI.md#stream-events-into-a-javascript-ui).

## [0.11.0] — 2026-11-28

**Global cooldown and buff consumption.** Rotations can model a shared
cooldown with off-GCD actions, and action, segment, and proc effects can
consume an active buff. Existing JSON configs retain their behavior.
Rust callers constructing actions or simulation defaults gain an optional
field.

### Added
- **`remove_buff` effect.** `{ "remove_buff": "<buff>" }` in an action's,
  segment's or proc's effects list ends every live instance of the buff
  at that instant (a no-op when it is not up). It runs after the landing
  is measured, so a spender still benefits from what it consumes, and it
  closes uptime, stacks, conditions and live ticks as one state change.
  Action and segment removals are deterministic, so EV and Monte Carlo
  agree exactly. When a PROC removes a buff (directly or through its free
  cast) and any sim expression reads that buff or a condition it drives,
  `sim::run` fails closed in `Mode::Expected` and names Monte Carlo:
  EV's averaged proc schedule cannot represent the branch. Removing an
  `ev_uptime: expected` buff is a compile error. `SimPlan` gains
  `ev_inexact_removal`. Pinned by `tests/remove_buff.rs` (11 tests), and
  the lexicon gains a `remove_buff` entry.
- **Global cooldown.** `SimDefaults::gcd` and `ActionDef::gcd` (both
  optional `NumOrExpr`, evaluated at cast start in the pre-payment world)
  add a GCD lock: a GCD-bound action may not begin while the lock is held
  and arms it to `now + gcd` when it begins. The lock runs concurrently
  with the cast, so a cast longer than the GCD is paced by its cast time
  and an instant waits the lock out. The action's value overrides the
  defaults block; the literal `0` puts an action OFF the GCD (it neither
  waits nor arms, so it weaves inside another action's GCD), while an
  expression evaluating to `0` stays GCD-bound. A blocked rule is
  skipped like one on cooldown, a cancel's replacement is gated too, and
  proc free casts ignore the lock. Pinned by `tests/gcd.rs` (15 tests,
  every resolution cell plus haste-expression, segment, cancel and
  free-cast contrasts); the lexicon gains a `gcd` entry.

### Upgrade notes
- `EffectDef` and `CompiledEffect` gain a `RemoveBuff` variant (both are
  `#[non_exhaustive]`, so downstream matches already carry a wildcard).
- `ActionDef` and `SimDefaults` gain a public `gcd` field, so Rust
  struct literals need `gcd: None`. JSON configs are unaffected: absent
  everywhere means no GCD, and every pre-existing number is unchanged.

## [0.10.0] — 2026-11-27

**Player cancels.** Version 0.10.0 lets a rotation rule allow a
higher-priority rule to cancel its segmented cast at a segment boundary
(design slice 5). This is the Rolling Slam shape: cancellable after the
first hit. Each action's report gains a `cancelled` count. Every number
for a config that doesn't use `interrupt` is unchanged. The new `Rule`
fields change Rust struct literals (see Upgrade notes), so this is a
minor release.

### Added
- **Player cancels** (#33, design slice 5). `Rule::interrupt` (default
  false) lets a higher-priority rule cancel a segmented cast at a segment
  boundary: after a non-last landing, the first rule above the cast's
  starting rule whose `when`, cooldown and cost pass begins at once.
  Those higher rules' `when` reads the boundary's `segments_done` /
  `segments_remain`; their cost is checked with both at 0, the world the
  cast start pays it in. `interrupt_if` (optional; any sim expression,
  including `segments_done`, `segments_remain` and `objective.<name>`)
  gates which boundaries are candidates. A cancel keeps the paid cost,
  the armed cooldown and everything landed segments did; the unlanded
  rest, including action-level `gain` and `effects`, never happens. No
  cancel at the horizon instant. The check draws no RNG, so EV and Monte
  Carlo apply the same rule; the counts agree when the scanned rules'
  inputs are deterministic.
- **`ActionReport.cancelled`**: casts of the action cut short by a
  cancel (still counted in `casts`). Pooled as a rounded mean in MC.
  Every config without `interrupt` is numerically identical (every
  number unchanged); serialized reports gain `"cancelled": 0`.

### Upgrade notes
- Rust `Rule` struct literals need `interrupt: None, interrupt_if: None`.
  JSON configs are unchanged.
- `ActionReport` is `#[non_exhaustive]`, so `cancelled` is additive for
  Rust consumers. Serialized reports gain a `"cancelled"` field on every
  action (0 when nothing cancels).

## [0.9.1] — 2026-11-27

A bug-fix release: when a resource's `max` or `regen_per_sec` changes
mid-fight, the new value no longer applies to the time before the
change. Configs whose resource max/regen never changes mid-fight are
byte-identical, and so are both consumers' numbers.

### Fixed
- **A resource's new `max`/`regen_per_sec` no longer applies
  retroactively.** When a state change (a buff applied or expired, a
  phase boundary) re-derived a resource's max or regen, the pool was not
  settled first. The next cost, gain or the end of the fight then
  applied the NEW rate and cap to the whole span since the pool's last
  settle. Example: max 100, regen `"buff.boost * 10"`, a cost leaves the
  pool at 50 at t=0, `boost` applies at t=1. The pool now refills from
  t=1 and is capped for 14 s of a 20 s fight; before, the refill was
  credited from t=0, giving 15 s. Affects only configs whose resource
  max/regen changes mid-fight. A cap increase from a full pool was
  already right (the existing pin
  `resource_max_expr_refolds_against_the_applying_buff`, 15 s, is
  unchanged); `diablo4_rotation` and both consumers are unchanged.

## [0.9.0] — 2026-11-27

**Expected buff uptime in EV.** Version 0.9.0 lets a buff opt in, with
`ev_uptime: "expected"`, to carrying its exact probability of being up
through an EV run. A "Recently" buff driven by crits then reports the
same uptime in EV as in Monte Carlo, without running MC (#33 item 4,
which closes #33). Every config that omits the field is byte-identical.
The new `BuffDef` field changes Rust struct literals (see Upgrade notes).

### Added
- **`ev_uptime: "expected"` on a buff** (#33 item 4). In EV mode the buff
  carries a probability `P` of being up, built from the exact log of its
  proc application rolls, instead of a binary window opened when the
  accumulator crosses a whole application. For a buff applied by a
  high-chance `on_crit` proc (crit 0.23, 0.33 s casts, duration 4) EV
  `discrete` reports 0.9945 where MC says 0.9538; `expected` reports
  0.9538. `P` feeds conditions (`P·v + (1 − P)·static`), contributions
  (`value × P`), live `tick_objective` rates (`rate × P`) and the uptime
  and `avg_stacks` columns (`∫P / duration`). Defaults to `discrete`, so
  every config that omits it is byte-identical; MC ignores the field.
  Fail-closed at compile: needs `refresh` with `max_stacks: 1`, no
  snapshot tick, no proc with `icd > 0` applying it, no free-cast
  application, no `buff.` / `buff_remaining.` / `stacks.` reads of it, and
  no driven condition that a sim expression reads or another buff shares,
  and no contribution of its own gated (`condition`) on a condition it
  drives. `P` is exact only when the applying procs' chance (and the crit
  chance it conditions on) and the duration do not depend on the buff's
  own state; a buff that feeds its own proc (e.g. "on crit, gain X" where
  X grants crit chance, or a proc chance/duration reading an
  `objective.<o>` that depends on X) gets a mean-field `P`, likely
  slightly high against MC. That shape is not rejected (ROADMAP open
  debt). Design: `docs/superpowers/specs/2026-11-27-ev-expected-uptime-design.md`.
  Guide: chapter 7, "Buffs that depend on luck".

### Upgrade notes
- Rust `BuffDef` struct literals need `ev_uptime: Default::default()`
  (= `EvUptime::Discrete`): `BuffDef` is an exhaustive pub struct with no
  `Default` impl, so the new field breaks every Rust literal of it and
  the next release is a minor bump (0.9.0). JSON configs are unchanged.

## [0.8.0] — 2026-11-26

**Hit-level casts, first half.** Version 0.8.0 lets a timeline derive
"Recently" conditions from the hits it simulates (#33):
- an `on_non_crit` trigger;
- event chances that read pipeline stages;
- per-hit crit sampling (`crit_rolls`);
- multi-strike casts made of timed segments;
- sim timing fields that read Plan objectives, so cadence follows the build.

Every config that names none of the new fields is byte-identical.
Player cancels and outside interruptions follow in a later release.

### Upgrade notes
- **Compiled sim programs are now `SimProgram`** (#33 slice 6). Affects
  only consumers that inspect `SimPlan` internals; configs and the run
  API are unchanged.
- **`ActionDef::cast_time` is now `Option<String>`** (#33 slice 4).
  JSON is unchanged for every config that names it; Rust struct literals
  change `cast_time: "1".into()` to `cast_time: Some("1".into())`. An
  action naming neither `cast_time` nor `segments` is a compile error.
  `CompiledAction::cast_time` is `Option<SimProgram>` (`None` when
  segmented).
- **New reserved words `segments_done` and `segments_remain`.** A
  stat, condition, resource, action or buff already using either name now
  fails to compile ("reserved"); rename it.
- `Trigger::OnCast` rolls at the cast's first landing (completion for an
  unsegmented action), as it always did; the rustdoc said "cast begun".
- `Trigger` gained a variant (`OnNonCrit`): an exhaustive downstream
  `match` on it needs an arm. JSON and every existing config are
  unchanged.
- Rust `ActionDef` struct literals need `crit_rolls: None`. A fractional
  `hits_per_use` now fails under a resolved `per_hit` even with no
  `per_hit` proc.

### Changed
- Under `defaults.proc_rolls: "per_hit"` (or `crit_rolls: "per_hit"` on an
  action), Monte Carlo now rolls crit independently per hit and EV
  crit-gated weights follow (#33). Only an action that resolves to
  `per_hit` in a plan WITH events and measures `n != 1` hits moves
  (`n = 0` presents no crit-gated roll at all, where `per_cast` still
  presents one). That includes a plan with events but no `"crit"`
  event: it draws `n` independent branch masks per cast instead of one,
  and in EV a `per_hit` `on_non_crit` proc with `icd > 0` moves too,
  since the crit chance is 0. `"crit_rolls": "per_cast"` on an action
  restores the old behaviour. Per-hit sampling evaluates the sampled
  pipeline once per hit (up to 10 000 per cast), allocation-free.

### Added
- **`objective.<name>` sim reads** (#33 item 2, slice 6) — a `Plan`
  objective's deterministic expected value, readable in action
  `cast_time`/`cooldown`/`cost`/`gain`, segment `duration`, buff
  `duration`, proc `chance` and rule `when`; evaluated at each field's
  instant against that field's world (overlay for damaging action/segment
  fields, plain build otherwise); never sampled, no RNG draw, both modes.
  A compile error in `damage.stats` and resource `max`/`regen_per_sec`;
  an unknown name gets a did-you-mean. Configs reading none are
  unchanged. Cost: one `evaluate_phase` per read (per rule per decision
  for `when`/`cost`), plus an overlay `BuildState` clone for a damaging
  action.
- Public API: `SimPlan::segments_done_slot` and `SimPlan::objective_base`
  (pub) and the `SimProgram` re-export from `rtce::sim`;
  `CompiledValue::Expr` now holds a `SimProgram`.
- **Segmented actions** (`ActionDef::segments`, `SegmentDef`) — a
  multi-landing cast (channel, combo string, wind-up then slam) with a
  per-segment `duration`, `damage`, `effects` and `measure`
  (`segment ?? action ?? defaults`) (#33 slice 4). Action `gain` and
  `effects` run at the last landing; `on_cast` rolls at the first;
  hit-trigger procs roll per damaging segment; `crit_rolls` applies to
  each segment's own hits; an instant segment lands synchronously
  (and an all-instant action hits the livelock guard). Cost: one overlay
  world per damaging or effect-bearing landing instead of per cast (a
  wind-up last segment builds one when the action has effects).
- **`segments_done` / `segments_remain`** sim symbols — they describe the
  in-flight ROTATION cast: segments landed (counting the one being
  measured) and still to land during a segmented cast, `0` when none is
  in flight (so at every rotation decision). A proc-fired free cast at
  one of its landings reads that cast's values.
- **`ActionDef::crit_rolls`** (`per_cast` | `per_hit`, default inherits
  `defaults.proc_rolls`) — how an action's hits are sampled for crit; a
  `per_cast` `on_crit` proc gates on any hit, EV weight `1 - (1 - p)^n`
  (`on_non_crit`: `1 - p^n`) (#33).
- Event `chance`/`factor` may read pipeline stages before the first
  branched stage (#33). A later stage is a compile error naming it. The
  sim's EV crit weight evaluates the same prefix. Configs that read no
  stage are unchanged.
- **`on_non_crit` proc trigger** (#33) — the complement of `on_crit`.
  EV weight is `1 − crit_chance`; MC rolls when the cast's sampled crit
  bit is clear (the same single draw `on_crit` gates on, so under the
  default `per_cast` `crit_rolls` the pair fires exactly once per cast
  at chance 1 and `icd` 0). Same `rolls`/`icd`/`actions` semantics as
  `on_crit`; with no `"crit"` event every hit qualifies.

## [0.7.0] — 2026-11-21

**Sequential and long-running recurrences.** Version 0.7.0 adds ordered
step locals and batched galloping transitions to recurrence stages, so a
per-transition cascade reads directly and a recurrence that runs for
hundreds of thousands of logical steps finishes in a few dozen
transitions.

### Upgrade notes
- Recurrence JSON without `locals` or `batch` is unchanged and still
  serializes byte-identically (both are omitted when absent).
- Rust callers that build `RecurrenceDef` with a struct literal must add
  `locals: Vec::new(), batch: None`.

### Added
- **Ordered step locals for recurrence stages** (#29). An optional
  `locals` list of `{ name, expr }` is evaluated once per transition, in
  declaration order, after `until` and before any `next`. A local reads
  stage symbols, the previous state, the batch symbol and earlier locals;
  `next` reads all of them. `until` and `result` never do. A sequential
  per-transition cascade (take from one pool, pass the remainder to the
  next) now needs no phase counter or inlined duplication. Forward and self
  references, collisions and non-finite values fail with positioned
  errors; at most `plan::MAX_RECURRENCE_LOCALS` (256) per stage.
- **Batched galloping transitions for recurrence stages** (#30). An
  optional `batch: { symbol, max_size }` binds `symbol` to the number of
  logical steps the current transition represents. The engine chooses it:
  sizes double while candidates stay non-terminal (up to `max_size`,
  default 2^20, at most 2^30), then halve, and a terminal candidate is
  rolled back unless its size is 1. The terminal state is therefore reached
  by a single step, as it would be without batching. Every candidate counts
  against `max_iterations`. Draining a pool of 1,000,000 by 3 per step
  (333,334 logical steps) takes exactly 37 transitions, and results are
  bit-identical to single stepping whenever the batched `next` is exact
  and `until` is monotone.

### Changed
- The browser tutorial uses `@benjamin-small/browser-terminal` 0.5.0. It
  opts out of 0.5.0's default OPFS `/scratch` filesystem
  (`filesystem: false`), so the console keeps its app-only command set and
  plain prompt; editor JSON still reaches commands as `$game`, `$build`, ….

### Fixed
- Two `docs/CLI.md` pipeline examples that never ran in the browser
  terminal: `get` takes one column (`get report | get actions`, not
  `get report.actions`), and there is no `select` (use `map command`).

## [0.6.0] — 2026-08-16

**Config-owned bounded algorithms.** Version 0.6.0 lets a GameDef express
calculations that need either a deterministic scalar search or repeated,
simultaneous state transitions. Downstream integrations can now keep nonlinear
maximum-hit and repeated-hit EHP mechanics in portable RTCE configuration
instead of maintaining parallel calculator code.

### Upgrade notes

- Existing expression-stage and solve-stage JSON remains valid.
- Rust callers that construct or exhaustively match `StageDef` must account for
  its `Expression`, `Solve`, and `Recurrence` variants.

### Added

- GameDef pipelines now support deterministic bounded scalar-solve stages.
  Bounds and residuals compile once, bisection returns the greatest known
  feasible lower bound, configuration fixes both tolerances and an iteration
  budget, and invalid brackets or non-finite samples fail with `PlanError`.
- GameDef pipelines now support deterministic bounded state-recurrence
  stages. Configuration declares collision-checked local state, simultaneous
  next-state expressions, a terminal predicate, a result expression, and a
  hard transition budget. Expressions compile once, reusable scratch keeps
  evaluation allocation-free, and non-finite or non-terminating runs fail
  with stage-and-iteration context on native and Wasm.

### Changed

- The public Rust `StageDef` struct is now an untagged enum over
  `ExpressionStageDef`, `SolveStageDef`, and `RecurrenceStageDef`. Existing
  expression-stage JSON is unchanged; Rust callers constructing stages
  directly must wrap the new expression variant.

## [0.5.1] — 2026-08-15

**Self-contained nonlinear expression math.** Version 0.5.1 lets GameDef and
SimDef configuration own formulas that require roots or fractional powers,
removing the need for downstream adapters to precompute poison-selection and
closed-form armour values.

### Added

- The shared expression VM now supports `sqrt(x)` and fractional
  `pow(base, exponent)` in every GameDef and SimDef expression location. Both
  use IEEE `f64` semantics, retain compile-time arity and stack-depth checks,
  and unblock config-owned strongest-roll and closed-form armour formulas.

## [0.5.0] — 2026-08-15

**CLI, browser lab, and applied-DoT observability.** Version 0.5.0 makes
RTCE usable without writing a Rust integration first. The same JSON runner now
powers a native command, a Docker-first demo, and a TypeScript/Wasm tutorial
that walks a gamer from one stat-sheet number through bucket math, critical-hit
branches, rotations, buffs, and Monte Carlo simulation. The library also gains
the missing diagnostics for applied damage-over-time mechanics: a config-owned
stat-sheet recipe and direct per-buff application, damage, and DPS reporting
from the timeline.

### Highlights

- **Run RTCE from a shell.** The private `rtce-cli` binary provides
  `evaluate`, `explain`, `simulate`, `lexicon`, and bundled demo commands.
  Native and browser clients share versioned JSON envelopes from
  `rtce-runner`; neither interface reimplements engine math.
- **Start with Docker.** The multi-target Dockerfile defaults to the CLI demo,
  serves the interactive tutorial from a second target, and can export a
  self-contained page that opens directly from a `file://` URL.
- **Learn the engine interactively.** The seven-step field guide combines live
  JSON editors, structured result cards, and a real browser terminal. Its Run
  button enters the corresponding CLI-shaped command, streams report-derived
  activity, and updates the GUI from the same result.
- **Diagnose applied DoTs.** `BuffReport` now identifies how many times an
  effect was applied and how much damage/DPS its tick objective contributed.
  The library-owned applied-DoT fixture exposes chance, duration, expected
  stacks, target multiplier, per-stack DPS, total DPS, and damage per
  application while proving target damage-taken modifiers are owned once.
- **Make config vocabulary explicit.** `rtce lexicon` and the browser
  dictionary distinguish schema fields, user-declared names, expression
  functions/operators, annotations, conventions, and engine-supplied context.

### Added — interfaces and tutorial

- A private `rtce-cli` workspace binary with `evaluate`, `explain`, and
  `simulate` commands, plus bundled `demo calc|sim|monte-carlo` runs. Outputs
  are versioned JSON envelopes shared with the browser interface.
- A private `rtce-runner` JSON adapter and `rtce-wasm` binding so native and
  browser interfaces compile and execute the same engine paths.
- A multi-target Dockerfile. The default `cli` target is the primary command
  demo; the `tutorial` target serves a static TypeScript/Wasm walkthrough.
- A seven-step browser tutorial powered by
  `@benjamin-small/browser-terminal`, with live editors for the committed guide
  fixtures and structured, pipeable `rtce` commands.
- A self-contained `rtce-field-guide.html` build that embeds both Wasm engines,
  JavaScript, and CSS so the tutorial also runs directly from a `file://` URL.
- Terminal-driven lesson runs: the GUI Run button enters the real command at
  the browser-terminal prompt, streams compilation, branch, cast, hit, buff,
  and distribution playback there, and updates the workbench from the same
  structured command result.
- Browser tutorial commands mirror the native CLI's `--game`, `--build`,
  `--scenario`, `--sim`, and `--rotation` arguments. Browser-terminal injects
  each live editor document as `$game`, `$build`, `$scenario`, `$sim`, or
  `$rotation` in place of a filesystem path.
- A shared `rtce lexicon` dictionary with searchable, lesson-specific browser
  examples.

### Added — library and reports

- Damaging buffs now report their application count, directly attributed
  damage, and DPS alongside uptime and average stacks. A library-owned
  applied-DoT fixture pins a complete poison-shaped stat-sheet breakdown,
  including single ownership of target-side damage multipliers.
- Monte Carlo `Distribution` reports now include `iterations`, `min`, and `max`
  alongside mean, population standard deviation, and percentiles, making it
  explicit how many fights ran and what the observed bounds were.
- `event_multiplier` is a readable alias for the engine's branched-stage event
  factor. The legacy `event_factors` spelling remains supported and retains its
  serialized trace field; a user-declared `event_multiplier` keeps its original
  meaning and shadows the alias.

### Changed

- The crit lesson now multiplies a declared, event-gated `crit_damage` bucket
  directly. `event_multiplier` and its `event_factors` compatibility alias
  remain available, but are presented honestly as advanced engine context.
- Build examples use `_`-prefixed annotations to identify the gear or rule that
  supplied a contribution without changing calculation semantics.
- Tutorial callouts now explain the actual config and engine behavior they sit
  beside, including buff conditions and simulation context, rather than using
  disconnected placeholder expressions.
- The lesson workspace keeps its header and tabs fixed while the config and
  terminal panes scroll independently; CLI demo controls remain visible at the
  top of each lesson without truncating the command or button label.

### Documentation and project infrastructure

- A GitHub Pages workflow builds and publishes the split TypeScript/Wasm
  tutorial from `main` with project-path-safe relative assets.
- Added the canonical license, testing guide, configuration reference, fixture
  guidance, repository metadata, CodeQL scanning, and protected-branch status
  checks.
- Added an applied damage-over-time guide covering the stat-sheet/timeline
  boundary, source-versus-target modifier ownership, snapshot objectives,
  stack policies, and the new report fields.

### Upgrading from 0.4.0

- Existing GameDef, BuildState, Scenario, SimDef, and Rotation JSON remains
  valid. `event_multiplier` is additive syntax; `event_factors` continues to
  work. A config that already declares `event_multiplier` retains that declared
  value rather than being captured by the alias.
- Serialized reports gain additive fields. `Distribution` adds `iterations`,
  `min`, and `max`; each `BuffReport` adds `applications`, `damage`, and `dps`.
  Consumers using strict external schemas should accept these fields before
  upgrading. Rust consumers are unaffected because these engine-produced
  report structs are `#[non_exhaustive]`.
- The CLI, runner, and Wasm crates are private workspace interfaces; only
  `rtce` and `rtce-testkit` remain part of the crates.io release path.

## [0.4.0] — 2026-08-01

**P8 — configurable semantics + one-world measurement.** A generic
engine should not hard-code the semantic choices real games make
differently: *when a cast measures its world*, *how a proc rolls against
a multi-hit cast*, *which of two coincident events resolves first*. Each
is now configuration — a `defaults` block (`measure` / `event_order` /
`proc_rolls`) with per-entity overrides where coherent, every knob a
named enum whose serde default reproduces 0.3.0 byte for byte (RNG
stream included; `diablo4_rotation`'s EV and Monte Carlo blocks and both
consumers are the standing proof). Around the knobs: what an action or a
proc DOES generalizes into one ordered `effects` list, unknown config
keys fail closed with a did-you-mean, non-finite config numbers stop
coming back `Ok(NaN)`, and the ONE deliberate behavior change fixes the
semantics the 0.3.0 release review flagged as arguably wrong — a cast
now measures one world, build AND phase. The phase closes with the
`refresh`+live-DoT coverage debt paid, a `strongest` worked example
(`poe2_ignite`), and the docs discipline codified as standing rules. Shipping
alongside it, and the reason this version is dated later than it was
staged: `docs/guide/`, a seven-chapter walkthrough that builds one small
RPG from a single stat to a Monte Carlo distribution.

### Upgrading from 0.3.0 — read this first

**One deliberate behavior change: one world per measured cast (P8c).**
Numbers move ONLY for a config where one action's `apply_buff`/`effects`
list contains BOTH a buff that drives a condition AND a later snapshot
`tick_objective` whose objective reads that condition — the captured
rate drops to the pre-list value (through 0.3.0 the capture read a
frozen build against the LIVE phase, so a pure list reorder could double
a DoT). Neither consumer qualifies; full detail under "Fixed" below.

**A typo'd config that parsed in 0.3.0 now FAILS CLOSED (P8a).** A key
no config struct declares was silently ignored — `"tick_objectiv"`
silently meaning "no DoT" — and is now a positioned error carrying its
own remedy: ``unknown field `tick_objectiv` on buff `poison` — did you
mean `tick_objective`?``. Rename the key the error names (when nothing
is within edit distance 2, the error lists the valid fields instead).
Keys starting with `_` remain the documented annotation namespace, at
every nesting level. Configs with no typos — including both consumers'
committed gamedefs — pass unmodified.

**The `icd: NaN` class of rejections widens (P8a).** 0.3.0 rejected a
non-finite/negative `ProcDef::icd` because NaN silently DELETED the
internal cooldown; 0.4.0 extends the same fail-closed treatment to the
values that silently poisoned results instead: `Contribution::value` (on
both halves of the shared type — `BuildState` and `BuffDef`
contributions), `BuildState.stats` values, and `Phase.stats` overrides.
A NaN/inf there used to return `Ok(NaN)`/`Ok(inf)` with no error
anywhere (including `Ok(dps = 0)` on a utility-only rotation); each is
now a positioned error. If this rejects your config, the numbers you had
were wrong.

**`sim::SimScratch` is REMOVED from the public API (P8f).** It spent
0.2.0–0.3.0 constructible, re-exported, and accepted by NOTHING —
`sim::run` builds its scratch internally, as it always did. If you
constructed one, delete the call; nothing could have consumed it. (If
batch scratch reuse ever earns a `run_with_scratch` variant, the type
returns as that variant's parameter.)

**Rust source breaks, consolidated** (permitted under 0.x; the JSON
surface is unaffected except as above). Neither consumer constructs any
affected type, and both were re-verified byte-identical per task:

- Nine existing config structs gained a public `extra` field (serde
  flatten, the P8a unknown-key collection): `SimDef`, `ResourceDef`,
  `ActionDef`, `ActionDamage`, `BuffDef`, `ProcDef`, `Rotation`, `Rule`,
  `EventDef`. Exhaustive struct literals need
  `extra: Default::default()`. (The seven structs consumers DO construct
  exhaustively — `GameDef`, `BucketDef`, `StageDef`, `BuildState`,
  `Contribution`, `Scenario`, `Phase` — deliberately gained no field;
  they reject unknown keys at parse instead.)
- New public config fields: `SimDef::defaults` (`SimDefaults`, itself
  new with `measure`/`event_order`/`proc_rolls`), `ActionDef::measure`
  (`Option<Measure>`), `ProcDef::rolls` (`Option<ProcRolls>`), and
  `ActionDef::effects`/`ProcDef::effects` (`Vec<EffectDef>`).
- Compiled-side renames: `sim::ProcEffect` is now `sim::CompiledEffect`;
  `CompiledProc.effect`/`CompiledAction.apply_buff` are replaced by
  `effects: Vec<CompiledEffect>`; `CompiledAction` carries the resolved
  `measure`, `CompiledProc` the resolved roll policy, `SimPlan` the
  resolved event order (all `#[non_exhaustive]`, engine-constructed).
- The new enums — `Measure`, `EventOrder`, `ProcRolls`, `EffectDef` —
  are `#[non_exhaustive]` from birth: `match` them with a wildcard arm.
  (`NumOrExpr` stays exhaustive by design.)

### Added — a progressive guide (docs)

- **A progressive guide — `docs/guide/`.** Seven markdown chapters
  building one made-up archer RPG concept by concept, from a single stat
  (chapter 1, `hit = 120`) to a sampled distribution over a 60s fight
  (chapter 7). Each chapter has a runnable, CI-gated companion,
  `examples/guide_01_one_number.rs` … `guide_07_monte_carlo.rs`, carrying
  the chapter's numbers as hand-derived assertions. The examples grow
  strictly by addition, so `diff`ing chapter N against N+1 shows exactly
  what a concept cost.

  Chapters 1–4 are the calc tier; 5–7 the sequencing tier, sharing one
  `GameDef` unchanged from chapter 4. **Chapter 6 names a divergence that
  was previously derived but unnamed**: a buff's *time-weighted* uptime
  (0.25 here) is not the *cast-weighted* uptime the damage actually
  experienced (0.20), because a 2.5s window straddles two integer cast
  completions rather than two and a half — and because the completion
  coincident with the buff's application is scheduled first and measures
  without it. Both uptimes are pinned, in both directions, along with the
  41.85-damage error a naive round-trip through the calc tier produces.
  The same divergence is latent in `examples/diablo4_rotation.rs`
  (0.4 integrated, 3 active completions per 10 slots).

  The chapter also runs `defaults: { measure: "cast_start" }` as a
  contrast and pins what it actually does: the cast-weighted uptime moves
  to **0.30**, overshooting rather than converging (8064.96 damage /
  134.416 dps, a 7-and-11 active split). `measure` and `event_order`
  choose which side of a boundary a model errs on; they cannot make the
  integrated 0.25 reachable, because a 2.5s window cannot contain two and
  a half casts. The example asserts that 0.20 and 0.30 *bracket* 0.25
  rather than converging on it.

- **`crates/rtce/tests/guide.rs` — the guide's drift gate.** Every fenced
  ```json block in a chapter must carry `title=<file>` and be
  byte-identical to that file in `tests/fixtures/guide/`, which is what
  the chapter's example `include_str!`s. Untitled blocks are rejected
  (the gate would otherwise be bypassable by omitting the title),
  orphaned configs are rejected, and the block count is floored so the
  scanner cannot pass vacuously.

  A fourth test, `no_example_includes_from_outside_the_crate`, closes a
  **blind spot in the release gate** found while staging this work. The
  guide's configs were first written under `docs/guide/configs/`, which
  builds fine from a git checkout and produces a crate that *cannot
  compile its own examples* once installed from crates.io — `cargo
  package` ships only files under the crate root. `cargo publish
  --dry-run` does not catch it, because its verify step builds the
  library and not the examples. The configs now live in
  `tests/fixtures/guide/` alongside the `d4`/`poe2` fixtures, and the
  test rejects any example whose `include_str!` escapes the crate.

### Changed — `your_own_game.rs` retired into the guide (docs)

- **`examples/your_own_game.rs` is retired** — chapters 1–4 of the guide
  are it, grown one concept at a time. Its pins **148.20 / 113.28 are
  superseded** by chapter 4's **229.71 / 175.584**: the game picks up an
  `additive` modifier pool in chapter 2 that `your_own_game` never had,
  so the numbers legitimately move. No engine behavior changed —
  `crates/rtce/src/` carries doc updates only, and `diablo4_rotation`'s
  EV and Monte Carlo blocks are byte-identical.
- Crate-level docs: the examples list now names all thirteen examples,
  and "the one example that exercises sampling" is corrected to two —
  `guide_07_monte_carlo` samples too, and asserts a non-zero spread plus
  a hand-derived hard bound `[112.84, 181.04]` dps that no sampled fight
  may escape. The same correction lands in `README.md`.

### Added — the `strongest` worked example (P8f)

`examples/poe2_ignite.rs` — the fourth PoE2 slice, retiring the 0.3.0
release notes' "note what has NO example: `strongest`" caveat. One
ignite over rising, falling and TIED phase power (two applications, one
per 5s phase, on the committed PoE2-shaped fixture), every pin
hand-derived and CI-run: the stronger application REPLACES (DoT 1950);
a weaker one is DISCARDED WHOLE — rate and expiry, so the ailment
lapses at its original t=9 and the uptime column itself shows the
refusal (0.8 vs 0.9); a TIE loses too ("strictly higher", DoT 1200 not
1350). The contrast run is the same falling timeline under `refresh`,
whose unconditional re-capture trades 300 of DoT for a longer window
(2100 at uptime 0.9 vs `strongest`'s 2400 at 0.8) — exactly the trade
the policy exists to refuse. Also the policy's first Monte Carlo
coverage: MC reproduces EV to the bit (a win/lose comparison runs
against branch-blended captures, so WHICH instance wins can never
depend on the seed).

### Covered (behavior unchanged, but it was not pinned) — the 0.2.0 default DoT shape (P8f)

Not a behavior change — the closing of a recorded hole. The 0.3.0
release review counted the `(reapply policy × tick mode)` cells and
found `refresh` + LIVE `tick_objective` — the 0.2.0 DEFAULT DoT shape —
had ZERO behavioral coverage, and no live tick had ever run under
`Mode::MonteCarlo`. Now pinned (`sim::exec`'s `mod live_dot`), with no
bug found hiding:

- A utility on a 10s cooldown applying a duration-4 live-tick buff over
  20s accrues exactly its two windows at the branch-blended rate
  (8s × 62.5 = 500, uptime 0.4) — the tick stops at expiry and resumes
  on the cooldown recast.
- Under Monte Carlo a live tick is same-seed byte-deterministic AND
  equals EV EXACTLY — pinned against a deliberately BRANCHED tick
  objective, so "the rate is branch-blended in both modes, never
  sampled" is the assertion, not a tolerance band (mutating the tick to
  sample reads 487.5 against the pinned 500.0).
- A MID-WINDOW refold (another buff doubling the objective at t=2,
  strictly inside a [0,4) window) moves a live rate at that instant and
  a snapshot rate not at all — 875 vs 750 on the same layout under the
  same `refresh` policy, the gap exactly the 2s × 62.5 doubling. With
  this, every `(policy × tick)` cell has a discriminating test.
- From the P8f docs audit: the `measure` knob's override was pinned in
  only ONE direction (override against an omitted block); the other —
  a per-action override winning over a NON-default block — is now
  pinned too, mutation-proven both ways
  (`a_per_action_override_wins_over_a_non_default_defaults_block`),
  matching the two-direction coverage `proc_rolls` already had.
- From the whole-phase review: the LAST doc-claimed snapshot consumer
  with only one cell pinned — `Measure`'s rustdoc promises the snapshot
  feeds the tick capture of every `ApplyBuff` entry, but every
  tick-capture pin ran under the default measure. Now pinned in both
  cells on one single-cast fixture
  (`a_snapshot_tick_capture_reads_the_cast_start_world_under_cast_start`):
  a `rate = 100 × (1 + time)` overlay captured at t=1 under the default
  (rate 200 → DoT 600) and at t=0 under `cast_start` (rate 100 → DoT
  300); discarding the pending snapshot and re-measuring at completion
  reddens exactly the `cast_start` literal at 600.

### Fixed — positioned-error labels tell the truth under `cast_start` (P8f review)

The `damage.stats`/`hits_per_use` error contexts hardcoded "at cast
complete (t={now})" — under `measure: "cast_start"` a NaN stat at t=0
therefore errored "at cast complete (t=0)", where t=0 IS the cast start:
self-contradictory. The label is now the capture position ("at cast
start" / "at cast complete", supplied by the capture's caller — an
instant cast correctly keeps the completion label under `cast_start`).
Same family: `proc_roll_count`'s "measured hits_per_use {h} at t=…"
stamped the ROLL instant (the completion) on a value measured at cast
start; the stamp is now the MEASURED instant, which the cast's
measurement carries. Default-path wording is untouched (its long-standing
pins stay green); the `cast_start`-path wording has its own pin now
(`measured_value_errors_name_the_cast_start_instant_under_cast_start` —
all three error sites), so the labels cannot regress.

### Changed — Rust API (P8f)

- **`sim::SimScratch` is REMOVED from the public API** (see the
  upgrade section). The type survives crate-internally; the re-export
  and the public constructor are gone.
- `expr`'s `Program::max_depth` docs now state the ACTUAL depth-bound
  relationship instead of naming a constant the public API does not
  expose (`MAX_STACK` is `pub` only inside the private
  `expr::compiler` module): `max_depth <= 64` by construction, because
  `compile` rejects a deeper program with a positioned "expression too
  deep" error — reachable at ~64 right-nested levels, and now pinned at
  the EXACT boundary (63 levels compile with `max_depth == 64`; 64
  levels fail closed).

### Docs (P8f)

- **The front pages describe the 0.4.0 engine** (the P7e-T3 lesson,
  applied before release this time): the root README, the crate README
  (the crates.io page) and the crate-level rustdoc gain a "Configurable
  semantics" section — the `defaults` block, one sentence per knob, the
  cast-grid footgun's two config fixes — plus the unknown-key
  fail-closed story, the per-hit half of the EV/MC proc-agreement
  paragraph, and `poe2_ignite` in the examples tables (the "no
  `strongest` example" caveat retires everywhere).
- **The docs discipline is codified as standing rules** in the repo's
  `CLAUDE.md`, binding on future phases: every config field's rustdoc
  states its default, its evaluation instant and its interactions; every
  numeric doc claim ships with a contrast-run pin; every shipped
  `(default × override)` cell gets a discriminating test. The P8f audit
  against those rules produced the override-direction test and the
  `max_depth` boundary pin above; the whole-phase review added a
  corollary (now also in `CLAUDE.md`): the release-staging commit
  re-sweeps ROADMAP's version pointers, since cutting Unreleased into a
  version stales every "(Unreleased)" cross-reference in the same
  commit.
- Two review clarifications on the knob docs, each verified against the
  executor: `Measure` now states the measurement/attribution split (a
  boundary-spanning `cast_start` cast is PRICED against the start
  instant's world but CREDITED to the completion instant's per-phase
  row), and `ProcRolls`' once-per-cast chance rule now says outright
  that `chance` evaluates LIVE at the roll instant — the rule is about
  the count of evaluations, not their world; the `Measure` snapshot
  feeds only `Plan` evaluations.

### Added — `proc_rolls` (P8e)

```jsonc
{ "defaults": { "proc_rolls": "per_cast" } }     // | "per_hit"
// or per proc (the override lives on the proc — rolling is the proc's
// semantics; the hit count is already the action's):
{ "procs": { "spark": { "trigger": "on_hit", "chance": "0.2",
                        "rolls": "per_hit", "apply_buff": "glow" } } }
```

How a proc's chance is rolled against one damaging cast's hits.
Governs the hit-driven triggers (`on_hit`, `on_crit`); an `on_cast`
proc's event is the cast itself and rolls once per cast under either
setting (the instant-cast × `measure` precedent: documented, not an
error).

- **`per_cast`** (default) — one roll per damaging cast,
  `hits_per_use`-blind: the long-standing behavior, bit-identical
  (including the Monte Carlo RNG draw stream) for every config that
  names neither field, proven by the untouched suite and the
  byte-identical `diablo4_rotation` MC block.
- **`per_hit`** — one roll per MEASURED hit (the snapshot's
  `hits_per_use`, the same value the damage is multiplied by): the EV
  accumulator is fed once per hit (the `on_crit` crit-probability
  weight applies per hit) and multiple crossings can fire per cast at
  `icd: 0`; MC draws one Bernoulli per hit. The pinned fractional
  contrast: chance 0.2 × 5 hits × 20 casts → 4 fires per-cast vs 20
  per-hit.
- **The ICD-at-one-instant rule, stated and pinned:** all hits of one
  cast land at the same instant, so any `icd > 0` caps fires at one
  per cast even under `per_hit` — pinned as an EQUALITY (per_hit ==
  per_cast == 7 fires at chance 1 / icd 3 / 20 casts, both modes). A
  mid-cast fire hard-gates the cast's remaining hits (their mass is
  discarded, not banked — banking is exactly the EV-over-MC inflation
  the P6-review I1 fix removed; the per-hit ICD-bound EV/MC agreement
  regression pins 20 EV fires against the pooled MC mean). In MC a
  gated hit consumes NO RNG draw — the gate precedes the draw, pinned
  by full-report byte-equality: at chance 1 / `icd > 0` the per-hit
  stream collapses to the per-cast stream exactly, downstream samples
  included.
- **Chance is evaluated once per proc per cast** — the hits are
  simultaneous and share one measured world (P8c), so a fire mid-cast
  is never visible to its own sibling hits' `chance` (it IS visible to
  later procs in the batch and to later casts) — pinned by a
  self-feeding `chance` contrast.
- **Fail-closed, twice:** `per_hit` rolls a literal count, so a
  fractional measured `hits_per_use` (legal under the hits-blind
  `per_cast`) is a positioned run error naming the proc, the action,
  and the value — and the count is capped at 10,000 rolls per cast
  (`PER_HIT_ROLL_LIMIT`, golden-tested at the boundary): one config
  line must not hang the run loop, in an engine consumers run as WASM
  in a browser tab. Above the cap the same positioned error names the
  limit; the cap also closes the two large-float edges (values `≥2^53`
  are trivially integral, `as u64` would saturate) before they matter.
- Unchanged rules, restated where a reader will ask: a utility cast
  presents no hit roll under either setting, and a proc-triggered free
  cast rolls no procs at all (P7d).

### Changed — Rust API (P8e)

- `SimDefaults` gains the public `proc_rolls: ProcRolls` field and
  `ProcDef` the public `rolls: Option<ProcRolls>` field
  (source-breaking for exhaustive struct literals; neither consumer
  constructs either). `ProcRolls` is `#[non_exhaustive]` from birth,
  for the `Measure`/`EventOrder`/`EffectDef` reason — a third policy
  (a per-projectile-chain roll, a capped per-hit variant) is plausible
  and would land on this enum.
- `sim::CompiledProc` (already `#[non_exhaustive]`) carries the
  resolved policy per proc; the executor reads it at every roll, never
  the `defaults` block.

### Added — `event_order` (P8d)

```jsonc
{ "defaults": { "event_order": "scheduled" } }   // | "completions_first"
```

Which of two COINCIDENT queue events resolves first is now config.
SimDef-global ONLY, by design — ordering is a property of the queue, and
a collision involves two entities, so a per-spell tie-break would be
incoherent (the rationale lives on the `EventOrder` type).

- **`scheduled`** (default) — the honest name for the long-standing
  behavior: coincident events resolve in scheduling (`seq`) order.
  "Expiry before completion" was never a rule, only incidental — an
  expiry usually holds the lower `seq` because it was scheduled at the
  buff's application, earlier than the completion. Bit-identical to
  0.3.0: the rank the queue now carries is a CONSTANT under this
  setting (`QueueItem` orders by `(time, class_rank, seq)`, the rank
  computed at push), proven by the untouched suite and the
  byte-identical `diablo4_rotation` MC block.
- **`completions_first`** — every `CastComplete` outranks every
  coincident `BuffExpire`/`PhaseBoundary`/`Wake`; within a class, `seq`
  still decides, so seeded Monte Carlo stays deterministic under every
  setting.
- **The cast-grid footgun gains its second config fix** (`sim` module
  docs, "A buff expiring on the cast grid"): P8c's
  `measure: "cast_start"` moves the MEASUREMENT off the collision;
  `event_order: "completions_first"` moves the COLLISION itself — the
  completing cast measures WITH its still-live buff and its
  reapplication makes the pending expiry stale. `poe2_triggers` runs
  both against the same on-grid 2.0s shock: each alone restores bolt
  damage 1837.5 → 2175 at the same 0.95 uptime.
- **Pinned consequence, stated as designed:** the horizon cast of a
  zero-weight final phase — whose `scheduled` attribution (boundary first:
  900 / 250 / 1150) the 0.3.0 pin recorded as an incidental consequence
  of `seq` order — flips under `completions_first` to 1000 / 0: the
  completion resolves before the boundary and is measured under, and
  attributed to, the OLD phase. Horizon-drain semantics (P7e-T2) are
  unchanged: the knob decides which event at `t == duration` resolves
  first, never whether it resolves.
- **Within a class, `seq` still decides — pinned, not just documented:**
  a buff expiry and a phase boundary sharing an instant under
  `completions_first` resolve in scheduling order, observable through an
  instant cast whose eligibility flips at the expiry and whose damage
  names the phase it measured under
  (`within_the_rest_class_seq_still_decides_under_completions_first` —
  sub-ranking the rest class is NOT behavior-preserving).

### Changed — Rust API (P8d)

- `SimDefaults` gains the public `event_order: EventOrder` field
  (source-breaking for exhaustive struct literals; neither consumer
  constructs one). `EventOrder` is `#[non_exhaustive]` from birth, for
  `Measure`'s reason — a third policy (an explicit expiries-first, a
  per-class rank table) is plausible and would land on this enum.
- `sim::SimPlan` (already `#[non_exhaustive]`) carries the resolved
  order; the executor reads it at every event push, never the
  `defaults` block.

### Fixed — one world per measured cast (P8c: the phase's ONE deliberate behavior change)

Through 0.3.0, a snapshot `tick_objective` captured by an ACTION's
`apply_buff`/`effects` list read a FROZEN build against the LIVE
effective phase — so one buff driving both a bucket contribution and a
condition landed on a later entry's capture through one axis and not the
other, and a pure reorder of `["mark", "poison"]` DOUBLED the DoT at an
identical reported uptime (the 0.3.0 pin
`a_same_list_snapshot_capture_reads_a_frozen_build_but_a_live_phase`,
400 vs 800, flagged there as an open question).

Now every `Plan` evaluation in one cast's completion transaction reads
the cast's ONE `WorldSnapshot` — effective build AND effective phase,
captured together at the action's measured instant: the damage query,
`hits_per_use`, the EV `on_crit` weight, and every `ApplyBuff` entry's
tick capture. Both orderings of the list above now capture the pre-list
world; the pin is re-derived as an EQUALITY plus the literal
(`a_same_list_snapshot_capture_reads_one_frozen_world`: both 400 — the
old poison-first value; the fix moves mark-first DOWN, it invents no
third number).

Scope, precisely:

- **Sim-FIELD expressions are untouched.** `duration`/`cost`/`gain`
  keep their P7b instants and live sequential sim-state reads (the
  pandemic `buff_remaining` idiom, the P8b 0.2/0.1 effects-order pin,
  and the whole `expr_fields` net are byte-identical). "One world"
  governs `Plan` evaluations, never sim-state reads.
- **The proc path is untouched.** A proc-applied buff still captures
  the live ambient world at the fire, sequentially across the proc's
  own effects list; a proc-fired `cast_action` FREE cast is measured
  live at its own instant, never frozen to the triggering cast's
  snapshot (pinned by
  `a_free_cast_measures_live_ambient_not_the_outer_casts_snapshot`).

**Migration note — who moves:** numbers change ONLY for a config where
one action's `apply_buff`/`effects` list contains BOTH a buff that
drives a condition AND a later snapshot `tick_objective` whose objective
reads that condition (the captured rate drops to the pre-list value).
Neither consumer qualifies: `../diablo4-calc` and `../poe2-calcs` define
no `tick_objective` at all in any committed config, and both were
re-verified byte-identical (d4 default eval `17574.299999999996`, full
workspace green; poe2 `rtce_parity` 63/63). Every rtce example is
byte-identical, `diablo4_rotation`'s EV and MC blocks included.

### Added — the `defaults` block and `measure` (P8c)

```jsonc
{
  "defaults": { "measure": "cast_complete" },   // | "cast_start"
  "actions": { "bolt": { "measure": "cast_start", ... } }  // per-action
}
```

- **`defaults`** — package-wide semantic defaults, the new home for
  P8's knobs (`event_order` joined in P8d, above; `proc_rolls` joins in
  a later slice).
  Omitted (every 0.2.0/0.3.0 config) = every knob at its 0.3.0-behavior
  value; the block round-trips away unless it carries content, and it
  gets the full P8a unknown-key treatment ("unknown field `measur` on
  the defaults block — did you mean `measure`?").
- **`measure`** — the instant a cast's world is captured at:
  `cast_complete` (default — today's instant, byte-identical) or
  `cast_start` (the world the cast leaves behind as it begins: cost
  paid, cooldown armed, `casts.<self>` NOT yet counted, `gain` not yet
  credited). `ActionDef.measure` overrides per action. An INSTANT cast
  is always measured at the completion position, whatever `measure`
  says — the two share the wall-clock instant, and the intra-instant
  discontinuity this implies for `casts.<self>` (a zero-time cast
  counts from 1, an epsilon-time one from 0) is documented on `Measure`
  and pinned. The snapshot rides the in-flight cast; the completion
  transaction reads it instead of measuring afresh, and everything else
  about the transaction's order is unchanged.
- Teaching contrast in `examples/poe2_triggers.rs`: the cast-grid
  footgun (`shock` at an on-cadence 2.0s, bolt damage 2175 → 1837.5 at
  identical 0.95 uptime) is now FIXABLE by config —
  `defaults.measure: "cast_start"` restores 2175 (150 + 9×225,
  hand-worked: every bolt after the first starts strictly inside the
  previous completion's shock window). The `sim` module's footgun
  section now ends with that config.

### Changed — Rust API (P8c)

- `SimDef` gains the public `defaults: SimDefaults` field and
  `ActionDef` the public `measure: Option<Measure>` field
  (source-breaking for exhaustive struct literals of those types;
  neither consumer constructs them). `Measure` is `#[non_exhaustive]`
  from birth, for `EffectDef`'s reason: a third measurement instant
  (projectile impact, say) is plausible, and it would land on this enum.
- `sim::CompiledAction` gains `measure: Measure`, the RESOLVED instant
  (`#[non_exhaustive]`, only `compile` constructs it).

### Added — ordered `effects` list on actions and procs (P8b)

What an action does at cast complete and what a proc does when it fires
are now ONE ordered list each — `ActionDef::effects` /
`ProcDef::effects`, externally-tagged entries
(`{ "apply_buff": "shock" }` / `{ "cast_action": "comet" }`):

```jsonc
"procs": {
  "trigger_gem": {
    "trigger": "on_cast", "chance": "1", "icd": 3.0,
    "effects": [ { "apply_buff": "shock" },
                 { "cast_action": "comet" },
                 { "apply_buff": "shock" } ]   // repeats apply twice
  }
}
```

- **List order is execution order**, and sim state is SEQUENTIAL between
  entries (the P7b rule): a `cast_action` free cast bumps `casts.<name>`
  and lands its gains/damage/own-ApplyBuff before the next entry runs,
  so a later `apply_buff`'s `duration` expression sees it — pinned by a
  0.2-vs-0.1 uptime contrast where reversing a two-entry list is the
  only change. A repeated entry applies that many times (the P7d list
  precedent).
- **A proc can now do several things** — the 0.3.0 "exactly one of
  `apply_buff`/`cast_action`" limitation is gone, generalized to "a
  proc must do something" (an empty list after desugar is the compile
  error; BOTH sugar fields at once is still refused with its
  long-standing message).
- **`cast_action` stays proc-only.** On an `ActionDef` it is a
  positioned compile error: an action free-casting an action reopens
  the A→B→A recursion the free-cast guard closed (a free cast rolls no
  procs, so today's chains are one link long by construction); a
  bounded-depth chain design is tracked in `ROADMAP.md` for a config
  that actually needs one.
- **DEPRECATED (kept for 0.x): `ProcDef::apply_buff`,
  `ProcDef::cast_action`, `ActionDef::apply_buff`.** Each is sugar for a
  one-entry (per name) `effects` list and desugars at `sim::compile`
  into the IDENTICAL compiled form — every 0.3.0 config parses and runs
  byte-for-byte unchanged (the `diablo4_rotation` EV and MC blocks are
  the standing proof). Mixing sugar with an explicit `effects` list on
  ONE entity is a compile error ("ambiguous order — migrate the sugar
  into the `effects` list"). This also settles the `apply_buff` arity
  wart the 0.3.0 docs deferred: one list shape, both entities.
- **Typos inside an effect entry fail closed in the P8a voice**:
  `{ "apply_buf": "x" }` → ``unknown field `apply_buf` on an effect
  entry — did you mean `apply_buff`?`` (hand-written `Deserialize`
  replacing serde's "unknown variant" default); `_`-prefixed annotation
  keys are accepted inside an entry like everywhere else, and an entry
  must hold exactly ONE effect key.
### Changed — Rust API (P8b)

- `sim::ProcEffect` is renamed `sim::CompiledEffect`, and the compiled
  `CompiledProc.effect` / `CompiledAction.apply_buff` fields are
  replaced by `effects: Vec<CompiledEffect>` on both (the structs are
  `#[non_exhaustive]` and only `compile` constructs them —
  source-breaking only for code matching the old names; neither
  consumer does).
- `ActionDef` / `ProcDef` gain the public `effects` field
  (source-breaking for exhaustive struct literals of those two types;
  neither consumer constructs them).
- `EffectDef` is `#[non_exhaustive]` from birth, for the same reason
  `CompiledEffect` is: a later effect kind must land on both enums, so
  an exhaustive config enum would make it breaking anyway. Downstream
  `match`es over it need a wildcard arm; construction is unrestricted.

### Changed — unknown config keys now fail closed (P8a)

Every config struct now REJECTS a key it does not declare, instead of
silently ignoring it. In 0.3.0 a typo'd key parsed and silently meant
"field absent" — `"tick_objectiv"` silently meaning "no DoT" was the
standing example — which for search-loop consumers is a silent wrong
answer priced across thousands of configs. The error is positioned and
carries its own remedy:

```
unknown field `tick_objectiv` on buff `poison` — did you mean `tick_objective`?
```

**Migration:** rename the key the error names (the did-you-mean is the
fix in every observed case); when nothing is within edit distance 2 the
error lists the valid fields instead. Configs with no typos — including
both consumers' committed gamedefs — pass unmodified.

- **The `_` namespace is the documented annotation escape hatch.** Keys
  starting with `_` (`_source`, `_scope`, `_shape`, …) are accepted at
  EVERY nesting level, exactly as the committed fixtures already use
  them. On the `SimDef`-side structs they are collected into a new
  public `extra` field (serde flatten) and survive serde round-trips; on
  the structs below they are accepted and dropped at parse, which is the
  same fate the 0.3.0 derived `Deserialize` gave them.
- **Where rejection happens.** `SimDef`, `ResourceDef`, `ActionDef`,
  `ActionDamage`, `BuffDef`, `ProcDef`, `Rotation`, `Rule` collect
  unknowns and fail at `sim::compile`; `EventDef` likewise at
  `plan::compile` — in all nine cases the error names the entity's
  registry name. `GameDef`, `BucketDef`, `StageDef`, `BuildState`,
  `Contribution`, `Scenario`, `Phase` reject at PARSE via hand-written
  `Deserialize` impls instead (with the context the struct itself
  carries, e.g. ``phase `boss` ``): each of these seven is constructed
  in Rust with exhaustive struct literals in at least one consumer (the
  union across the two consumers covers all seven), so they deliberately
  gain **no** new field.
- **Rust source compatibility:** adding the public `extra` field to the
  nine collect-side structs is source-breaking for exhaustive struct
  literals of THOSE types (add `extra: Default::default()`); neither
  consumer constructs any of them, and the seven structs consumers do
  construct are unchanged.
- **`NumOrExpr` reports what it expected.** A malformed value (e.g.
  `"cooldown": true`) now errors with `expected a number (literal) or a
  string (expression)` instead of serde's "data did not match any
  variant of untagged enum".
- **`tick_objective` object form.** The hand-written map visitor
  replaces the `TickObjectiveObj` + `deny_unknown_fields` machinery; an
  unknown key now reads ``unknown field `snapshots`, expected
  `objective` or `snapshot` `` (0.3.0's error was serde's untagged "did
  not match any variant"), `_` keys are accepted there too, and the
  bare-string form plus the serialize-live-back-to-bare-string
  canonicalization are unchanged.

### Fixed — non-finite config numbers no longer come back `Ok(NaN)` (P8a)

Validation debt from the 0.3.0 release review: a `NaN`/`inf` in the
inputs below used to propagate through the folds and return as an
`Ok(NaN)` / `Ok(inf)` objective, silently. Each is now a positioned
error, mirroring the existing `Phase.uptimes` "must be finite" rule:

- `Contribution::value`, on BOTH halves of the shared type — a
  `BuildState` contribution at `Plan` build resolution ("contribution
  value into bucket `boost` must be finite, got NaN") and a
  `BuffDef::contributions` entry at `sim::compile` (named with its
  buff).
- `BuildState.stats` values, at `Plan` build resolution.
- `Phase.stats` override values, alongside the existing uptime check.
- The same three, ONCE at `sim::run` entry (before the event loop):
  a utility-only rotation completes with zero `Plan` evaluations, so the
  per-evaluation checks above never fired on that route and a NaN build
  used to come back `Ok(dps = 0)` silently while the NaN flowed into
  rule gates and resource regen.

No numeric path changed: `diablo4_rotation`'s EV and Monte Carlo blocks
are byte-identical, and both consumers' pinned numbers are untouched.

## [0.3.0] — 2026-07-26

**P7 — PoE2 test bed + instance mechanics.** A second, independent
consumer proves the engine is not shaped around one game, and the
sequencing tier grows the counted/snapshotted state an ARPG actually asks
for: buff stacks with reapply policies, snapshot DoTs, action-scoped
buffs and procs, and expression-valued sim fields.

`poe2-calcs` is that second consumer (the harness lives in that repo, not
this one): a generated 209-stage `GameDef` + adapter reproduces its native
calculator to 1e-9 across 63 parity tests — standing references 124.53 /
129.51 / 793.76 dps — with a 156-pair `(StatId, ModKind)` sweep guarding
against silent routing drift. Its native math is untouched; this is a
proof, not a switchover.

### Upgrading from 0.2.0 — read this first

Every 0.2.0 JSON config parses unchanged, and a field that only ever held
a number still reaches the executor as the identical `f64`. Three things
can still surprise you.

**Four behavior fixes can move numbers**, each for a narrow class of
config. Full detail in "Fixed" below; the short form:

| Fix | Moves numbers for |
|---|---|
| the fight horizon is DRAINED | any config where a SECOND event (usually a `BuffExpire`, but a `PhaseBoundary` too) lands on the fight's exact end instant alongside a completing cast — most often integer buff durations against an integer `duration`. The cast there was dropped whole: count, damage and `apply_buff`. |
| EV `on_crit` weight measured before the cast's own procs | configs with an `on_cast`/`on_hit` proc that changes crit chance, run under `Mode::Expected`. |
| a proc's effect is visible to a later proc in the same batch | configs whose proc `chance` reads sim state (`casts.*`, resources, `buff*.*`) that another proc mutates in the same trigger batch. |
| a resource's `max`/`regen_per_sec` re-derived against the state that caused the refold | configs whose resource `max`/`regen_per_sec` names sim state rather than plain stats/conditions. |

Three further fixes are in "Fixed" but are NOT in that table, because
none of them can move a 0.2.0 config's damage or dps: the frozen
`apply_buff` overlay (that surface is new in 0.3.0), the
`condition_uptime` clamp (report-only), and the `ProcDef::icd` validation
(which REJECTS a config rather than re-scoring it — see below).

Nothing in this repo moved: `examples/diablo4_rotation.rs` holds byte for
byte at 225199.1088 total / 3753.31848 dps / 0.4 vuln uptime, and both
downstream consumers are byte-identical.

**One config that compiled in 0.2.0 no longer does.** `ProcDef::icd` is
now required to be finite and `>= 0`. That can only reject a config whose
`icd` was NaN, infinite, or negative — and a NaN one was silently running
with NO internal cooldown at all, so if this error fires, the numbers you
had were wrong. (A second, far more pathological rejection is described
under the horizon drain: a scenario ending in more than 10,000
zero-weight phases.)

**Rust source-breaking (permitted under 0.x, but you deserve the
warning).** New fields on `ActionDef` (`apply_buff`), `ProcDef`
(`actions`) and `BuffDef` (`max_stacks`, `on_reapply`) break any
exhaustive struct literal constructing them in Rust. JSON is unaffected.
The fix: add the new fields explicitly with their 0.2.0-equivalent
values — `apply_buff: Vec::new()` on `ActionDef`, `actions: None` on
`ProcDef`, `max_stacks: 1` and `on_reapply: ReapplyPolicy::Refresh` on
`BuffDef` — or stop writing them exhaustively. `ActionDef` and `BuffDef`
both have a `Default` (`BuffDef`'s is hand-written precisely so
`max_stacks` defaults to `1` rather than `u32`'s `0`), so
`ActionDef { cast_time: "1".into(), ..Default::default() }` and
`BuffDef { duration: 4.0.into(), ..Default::default() }` both compile and
both give you 0.2.0 behavior. `ProcDef` has no `Default`; name
`actions: None` there.

Field TYPES also changed. `BuffDef::tick_objective` is now
`Option<TickObjective>` rather than `Option<String>`, and the five newly
expression-capable fields — `BuffDef::duration`, `ActionDef::cooldown`,
and the values of `cost` / `gain` / `ActionDamage::stats` — hold
`NumOrExpr` where they held `f64` (both spellings still deserialize;
`NumOrExpr: From<f64>` covers Rust constructors). On the compiled
side, `CompiledBuff::tick_objective` is `Option<CompiledTick>` rather
than `Option<usize>`, and `SimReport::buff_uptime` is REPLACED by
`buffs: BTreeMap<String, BuffReport>` (`.uptime` plus the new
`.avg_stacks`).

**`#[non_exhaustive]` swept across every engine-produced type.** Adding the
attribute is itself a breaking change, so it wants a release that permits
one; under 0.x every minor bump does, and this is the first one after the
compiled and report surfaces settled. Now marked: every COMPILED type
(`SimPlan`, `CompiledAction`, `CompiledBuff`, `CompiledProc`,
`CompiledResource`, `CompiledRule`, `CompiledTick`, `CompiledValue`, and
the `ProcEffect` enum), plus `expr::Op` — the compiled instruction enum
reachable through `Program::ops()`, which P6 grew by nine variants — every
read-only REPORT type (all seven in `sim::report`, plus
`plan::Explanation` / `PhaseTrace` / `BranchTrace` and
`search::CandidateResult`), and both ERROR types (`PlanError`,
`ExprError`). The rationale is uniform: the engine constructs them, no
consumer does, and every sequencing phase so far has added a field or a
variant to one — so later measurements should be additive rather than
breaking. If you construct or exhaustively destructure any of them, you
cannot after 0.3.0; read them field by field instead, and `match` on
`ProcEffect` and `Op` with a `_` arm.

The CONFIG types are deliberately NOT marked, so a caller building a
`GameDef`/`SimDef`/`BuildState`/`Scenario` in Rust can still write a
struct literal.

### Added

- **Expression-valued sim fields (P7b).** `BuffDef::duration`,
  `ActionDef::cooldown`, the `cost`/`gain` amounts, and the
  `ActionDamage::stats` values now accept a plain number OR an expression
  string over the sim symbol space (`simdef::NumOrExpr`, untagged serde).
  **Compatibility, precisely scoped:** every 0.2.0 config PARSES
  unchanged, and a literal reaches the executor as the identical `f64` the
  old field held — a `Num` is pre-baked into a constant at `sim::compile`,
  so the literal path adds no evaluation and no rounding (pinned by a test
  that replays the P6 spec's exact numeric JSON and reproduces the P6c
  starvation cadence). That is a claim about the FIELDS. Two deliberate
  executor behavior fixes below can move results for configs that hit
  them; everything else is unchanged, including the `diablo4_rotation`
  pins.

  An expression is parsed at `sim::compile` with the usual positioned
  fail-closed errors (pipeline stages/buckets stay invisible — pinned at
  all five sites). Evaluation instants are fixed and documented per field:
  `duration` at application (SNAPSHOTTED onto that window — a later
  stat/phase change never moves an expiry already in flight), `cooldown`
  and `cost` at cast start, `gain` and `damage.stats` at cast complete. A
  non-finite result is a run error at that instant naming the field and
  the instant; `duration`/`cooldown`/`cost`/`gain` additionally reject
  negatives. A `duration` expression reads the LIVE state at application,
  which differs between a first application and a REFRESH (on a refresh
  the outgoing window is still in force, so `buff.<self>` is 1 and
  `buff_remaining.<self>` is the time left on the window being replaced) —
  that is what makes pandemic-style refreshes, `"min(12,
  buff_remaining.x + 8)"`, expressible as data.

  `sim::CompiledValue` is new public API (`#[non_exhaustive]`), and the
  `CompiledAction`/`CompiledBuff` fields for these five hold it instead of
  `f64`.

- **Buff stacks and reapply policies (P7c-T1).** A buff is now internally
  an INSTANCE LIST, and `BuffDef` gains `max_stacks` (default `1`; `0` =
  unbounded) and `on_reapply` (`refresh` | `add_refresh_all` |
  `add_independent` | `strongest`, default `refresh`). Every 0.2.0 config
  names neither field and gets exactly its old behavior: `refresh` with
  one instance IS the binary buff, and the `diablo4_rotation` pins hold
  byte for byte (225199.1088 / 3753.31848 / 0.4, MC block included).

  `add_refresh_all` counts up to the cap and resets EVERY instance's
  expiry (one shared clock — PoE2 charges); `add_independent` gives each
  instance its own duration and, at the cap, evicts the earliest-expiring
  one (PoE2 poison). `strongest` landed in P7c-T2 (below), and `refresh`
  alongside a `max_stacks` other than `1` is rejected rather than silently
  ignored.

  What a stack count scales, and what it deliberately does not:
  `contributions` fold with their VALUE multiplied by the count (3 stacks
  of `+10` in a `product` bucket read `×1.30`, not `×1.10³`) and a live
  `tick_objective` ticks at rate × count; `conditions` are driven at their
  full configured value while ANY instance is live and are never scaled by
  it. New symbol `stacks.<buff>` (the count) joins `buff.<buff>` (`1`
  while any instance is live) and `buff_remaining.<buff>`, which is now
  the LONGEST remaining window across live instances.

  `SimReport::buff_uptime` is REPLACED by `buffs: BTreeMap<String,
  BuffReport>` carrying `uptime` plus the new `avg_stacks` (the
  time-integrated mean stack count), matching how `actions`/`resources`
  have always reported per-entity results — buffs were the last entity
  with a bare parallel map. Every report type in `sim::report` is now
  `#[non_exhaustive]`, so later measurements stop being breaking changes
  for external constructors.

- **Snapshot DoTs and `strongest` (P7c-T2).** `BuffDef::tick_objective`
  becomes `Option<TickObjective>` and accepts two JSON shapes: the 0.2.0
  bare name (LIVE — re-evaluated on every state change, × the stack
  count, and what a live objective serializes back to) or
  `{ "objective": …, "snapshot": true }`. A SNAPSHOT instance captures the
  objective's value at its own application and ticks that rate unchanged
  to expiry; the buff's total rate is the SUM over live instances, with
  the stack count inherent in the sum rather than multiplied in again.
  Nothing re-reads the `Plan` for such a buff, so an instance is immune to
  every later stat, phase and buff change — PoE2 ailment semantics.

  A rate is captured against the state the instance LANDS ON — before its
  own application folds in, the same instant `duration` is evaluated at.
  A buff whose own `contributions` feed the objective it ticks therefore
  SELF-AMPLIFIES, one application behind.

  A captured rate belongs to the APPLICATION and is never re-captured:
  `add_refresh_all` pushes an existing instance's EXPIRY out onto the
  shared clock while leaving its rate alone, and only a new instance
  (`refresh`'s replacement, an `add_independent` push, a `strongest` win)
  ever carries a new one. The policies differ sharply in what they do with
  a captured rate, and each variant documents its own case: `refresh`
  re-captures unconditionally, so a reapplication in a weaker moment
  LOWERS the DoT (the opposite of `strongest`); `add_refresh_all` never
  re-captures, and AT THE CAP discards the incoming rate entirely while
  still resetting the shared clock, so a capped stack can ride an old
  snapshot indefinitely; `add_independent` evicts the earliest-EXPIRING
  instance at the cap, not the weakest.

  `on_reapply: strongest` (PoE2 ignite) is now honored: the incoming
  instance replaces the incumbent only when its snapshot rate is STRICTLY
  higher, and a losing application is discarded whole — it moves neither
  the rate nor the expiry, so a weak reapplication cannot extend a strong
  ailment. It requires `snapshot: true` and `max_stacks: 1`; both are
  positioned, fail-closed compile errors otherwise (a LIVE tick objective
  is not enough — its rate belongs to the buff, not to an instance).

  Backward compatibility is unchanged: a 0.2.0 config writes a bare name,
  gets live semantics, and skips the fold transaction on a refresh exactly
  as before — the `diablo4_rotation` pins hold byte for byte, MC block
  included. New public API: `simdef::TickObjective` and
  `sim::CompiledTick`; `CompiledBuff::tick_objective` is now
  `Option<CompiledTick>` rather than `Option<usize>`.

  A snapshot rate is EV-blended in both modes (the capture calls
  `Plan::evaluate_phase`, never `evaluate_phase_sampled`), inherited from
  0.2.0's DoT integration: a tick is a continuous rate, not an event to
  sample. That is why EV and Monte Carlo agree so tightly on snapshot-DoT
  totals — they differ in when instances are applied, never in what each
  captures.

- **Action-scoped effects (P7d).** `ActionDef` gains `apply_buff:
  Vec<String>` — buffs the action itself applies when its cast COMPLETES,
  one application per list entry, each routed through the buff's own
  `on_reapply` policy exactly like a proc application. `ProcDef` gains
  `actions: Option<Vec<String>>` — a trigger filter naming the actions
  whose casts this proc considers; `None` (the default, and every 0.2.0
  config) is every action. Between them they retire the "icd equals the
  gating action's cooldown" trick that was previously the ONLY way to
  bind an effect to one action.

  The completion instant now has this fixed internal order: `gain` →
  `casts += 1` → measure and credit damage → `apply_buff` (list order) →
  proc rolls. So the applying cast never benefits from the buff it
  applies (the rule `damage.stats` already stated for procs), and a proc
  rolled by that cast always SEES it — an action's intrinsic effects
  resolve before the effects it merely triggers, so the whole
  `apply_buff` list precedes the whole proc batch and never interleaves
  with the procs' name order. A repeated name in `apply_buff` is applied
  that many times. A proc-triggered FREE cast applies its action's
  `apply_buff` too: it is an effect OF the action, like `gain` and
  `damage`, not part of the cast pipeline the free-cast path skips.

  A SNAPSHOT `tick_objective` applied by `apply_buff` captures under the
  CASTING ACTION's overlay — the effective build with that action's
  `damage.stats` folded on — so an ailment inherits the magnitude of the
  hit that applied it (a utility action has no overlay and captures the
  plain effective build). The PROC application path is deliberately
  UNCHANGED and still captures the ambient effective build; the two are
  pinned against each other as controls.

  Fail-closed at `sim::compile`: an unknown buff in `apply_buff`, an
  unknown action in an `actions` filter, and an EMPTY `actions: []` —
  which describes a proc that could never fire, and reads like `None`
  while meaning the opposite. A filtered-out cast is skipped before the
  ICD gate, before the `chance` evaluation and before any RNG draw, so in
  Monte Carlo mode a filter genuinely removes rolls from the stream
  rather than rolling and discarding.

  `examples/diablo4_rotation.rs` is rewritten off the trick — `frost_nova`
  carries `apply_buff: ["vuln_window"]` and the `nova_pulse` proc is
  DELETED, leaving the example with no procs at all. The cadence is
  unchanged and the EV pins are byte-identical (225199.1088 /
  3753.31848 / 0.4, and each action's own damage). Its Monte Carlo block
  DID move — mean 3743.0759 / std 210.1306 → 3746.6413 / 211.4556 —
  because the deleted proc used to consume one RNG draw per off-ICD
  `on_cast` roll (SEVEN per iteration; six of them stream-relevant, the
  seventh landing at `duration` with nothing sampling after it), and
  removing them re-phases which crit sample lands on which cast. Same
  distribution, different phase: the new mean sits 0.18% from the EV pin
  and the old one 0.27%, both well inside the example's own 2% band.
  pin.

  That seventh fire is worth naming, because it IS the trap: the old
  proc fired six times on Frost Nova as intended and a seventh time at
  t=60 on the Fireball/Firebolt completing exactly at `duration`, whose
  ICD had just cleared. The old config therefore applied `vuln_window`
  seven times where `apply_buff` applies it six, and the uptime pin only
  survived because the seventh window opened at the fight boundary and
  integrated to zero seconds. "icd equals the gating action's cooldown"
  never meant "only that action" — it meant "at most one per
  cooldown-length, whoever happens to trigger it".

  Within one `apply_buff` list, what a later entry sees splits across
  THREE axes — not the two an earlier draft of these docs claimed, and the
  third is a genuine trap:

  - **sim STATE is SEQUENTIAL.** The slot array is refreshed per entry, so
    a `duration` expression sees earlier entries' stack counts and live
    windows.
  - **the BUILD is FROZEN**, captured once before the list runs, so a
    snapshot magnitude does NOT see earlier entries' `contributions`.
  - **CONDITIONS are LIVE.** They are not part of the frozen build; the
    effective phase is rebuilt from every live buff on every application.
    So a snapshot magnitude DOES see a condition an earlier entry drives.

  The consequence: for a snapshot `tick_objective` whose objective reads a
  condition, LIST ORDER alone changes the captured rate, and no integrated
  report column shows it. Pinned by
  `a_same_list_snapshot_capture_reads_a_frozen_build_but_a_live_phase`,
  where reordering a two-entry list doubles the DoT (400 → 800) at an
  identical 0.8 reported uptime. Whether the phase should be frozen
  alongside the build is an open 0.4.0 question in `ROADMAP.md` — a
  behavior change, deliberately not made here.

  What the freeze DOES buy is intact, and is also pinned in both list
  orders: the damaging and utility paths agree. A damaging action freezes
  its overlay, a utility action freezes the plain effective build, and the
  same list means the same thing on both.

  New public API: `CompiledAction::apply_buff` (`Vec<usize>`) and
  `CompiledProc::actions` (`Option<Vec<usize>>`), both resolved to
  indices; `CompiledAction` and `CompiledProc` are now
  `#[non_exhaustive]`, joining `CompiledValue` and the `sim::report`
  types (the CONFIG types they mirror are deliberately not marked — a
  caller building a `SimDef` in Rust should be able to write a struct
  literal).

  Every 0.2.0 config parses and behaves unchanged — an action that names
  no `apply_buff` applies nothing, and a proc that names no `actions`
  considers every action. **Caveat for Rust downstreams:** that is a
  statement about JSON. Adding a field to `ActionDef` and `ProcDef` is
  SOURCE-breaking for anyone constructing either with an exhaustive struct
  literal — this repo had to touch every fixture in the file. Permitted under
  0.x, but an upgrader deserves the warning; add `apply_buff: Vec::new()`
  / `actions: None`, or switch to `..Default::default()` on `ActionDef`.

- **Three PoE2 worked examples (P7e)**, plus the committed fixture they
  run on. If you are upgrading FOR stacks, snapshot DoTs, or action-scoped
  procs, these are the fastest way in — each is a runnable slice with
  every pin hand-derived in a comment and asserted in CI, and each carries
  contrast runs that show what a plausible WRONG spelling of the same
  config produces:

  | Example | Mechanic | Pins |
  |---|---|---|
  | `poe2_charges` | `add_refresh_all`, `max_stacks: 3`, expression `duration`, `stacks.X` gating a rotation rule | 11748 damage / 293.7 dps / 2.25 avg stacks |
  | `poe2_poison` | `add_independent` unbounded, `snapshot: true`, applied by the skill's own `apply_buff` | 6000 hit + 11625 DoT / 881.25 dps / 3.875 avg stacks |
  | `poe2_triggers` | `ProcDef::actions` filter + `cast_action`, `apply_buff` on both a primary and a free-cast secondary | 9870 damage / 493.5 dps / 5 triggered casts |

  **Scope, honestly:** `crates/rtce/tests/fixtures/poe2/gamedef.json` is a
  PoE2-*shaped* demonstration slice — not Path of Exile 2's damage model
  and not derived from game data. Every coefficient is `representative`,
  chosen so each pin hand-derives. It exists to exercise the mechanics
  above end to end, not to price a real character.

  Note also what has NO example: `strongest` is pinned in the test suite
  only (`sim::exec`'s `mod snapshot`), and it is the reapply policy with
  the sharpest edge — a losing reapplication changes neither the magnitude
  nor the expiry.

  And note what these three do NOT exercise: **sampling.** Nothing in
  their configs samples — the fixture's crit is closed form
  (`1 + c·(m−1)`, the same choice `poe2-calcs`' generated gamedef makes)
  and every proc they define is `chance: "1"` — so each asserts that
  `Mode::MonteCarlo` reproduces its EV number EXACTLY, with zero spread,
  rather than within a tolerance band. That is deliberately the STRONGER claim (it fails if an
  RNG draw ever appears on a path that must stay deterministic), but it is
  a claim about exactness, not about Monte Carlo's distribution machinery.
  `examples/diablo4_rotation.rs` remains the only example that actually
  samples, and the only one reporting a non-degenerate spread.

### Fixed

- **The fight horizon is DRAINED, so a cast completing at
  `t == duration` is never silently dropped.** The run loop processed
  at most ONE event at the horizon: it popped an event, advanced the
  clock, handled it, then broke on `time >= duration` — so any other event
  already queued at that same instant was discarded, and WHICH one
  survived was decided by the heap's `(time, seq)` tiebreak. Concretely, a
  `BuffExpire` landing on the horizon carried the lower `seq`, popped
  first, and swallowed the `CastComplete` there — dropping that cast
  whole: its count, its damage, and its `apply_buff`. A cast at the
  horizon DID count when it was alone on the instant, so this was never
  "the horizon excludes its boundary"; it was order-dependent silent
  damage loss.

  The horizon rule is now stated in the public `sim` module docs and
  pinned: no cast BEGINS at or after `duration`; every event already
  scheduled AT `duration` is processed, in the usual `seq` order; a cast
  completing exactly at `duration` counts. The drain is bounded
  (`HORIZON_DRAIN_LIMIT`) and fails closed naming the looping event,
  matching the instant-cast livelock guard's shape.

  **Upgrading from 0.2.0: this can move your numbers.** Not every config
  with integer buff durations — the condition is narrower, and stating it
  as an absolute would be wrong: a SECOND event has to land on the
  horizon alongside the cast completing there. A buff whose expiries
  happen to fall on `duration` does it; one whose duration is long enough
  that no expiry reaches the horizon at all does not, and neither does
  one whose expiries simply miss it. The symptom is an off-by-one cast
  count that depends on the buff duration: a 10s fight of 1s casts
  applying a `refresh` buff reported 9 casts at durations 2 / 5 / 9 —
  and a CORRECT 10 at duration 9.5, and a correct 10 at any duration ≥
  10, where no expiry lands on t=10.

  A `BuffExpire` is only the most likely second event; a `PhaseBoundary`
  from a trailing zero-weight phase does it too. The bug was never
  specific to buffs — it was "at most one event resolves at the
  horizon". Nothing in this repo moved
  — no `sim::exec` pin, and `diablo4_rotation` holds byte for byte
  (225199.1088 / 3753.31848 / 0.4, MC block included), because its 60th
  cast was already alone at the horizon and its `vuln_window` expiries
  land at 4, 14, …, 54 — never at 60. A config of YOURS that does move was
  measuring the bug; the new number is the correct one.

  One edge becomes newly reachable and is pinned rather than left to
  drift: a ZERO-WEIGHT FINAL PHASE puts a `PhaseBoundary` on the horizon
  too, and since it was scheduled at sim construction it holds the lower
  `seq` and resolves first — so a cast completing at `duration` is
  measured under, and credited to, that zero-width phase. That follows the
  `seq` rule and is a consequence of draining the instant, not a designed
  statement about what a zero-width phase should own.

  **One NEW failure mode**, from that same edge. The drain must walk every
  event at the horizon, so a scenario ending in more than
  `HORIZON_DRAIN_LIMIT` (10,000) zero-weight phases — each of which
  schedules a boundary at exactly `duration` — now returns a fail-closed
  `PlanError` naming the offending phase, where 0.2.0 returned a report.
  Pathological (it takes ten thousand trailing zero-weight phases), but it
  is a config that used to produce a number and no longer does, so it
  belongs in an upgrade note and not only in the code. The bound covers
  the HORIZON INSTANT ONLY — the run loop is deliberately unbounded at
  every other instant.

- **A proc's effect is now visible to a later proc in
  the same trigger batch.** Proc `chance` expressions were evaluated
  against a slot array whose time-varying tail (`buff.*`,
  `buff_remaining.*`, resource amounts, `casts.*`) was refreshed once per
  BATCH, while the stat/condition prefix already refolded whenever an
  effect fired — so a chance could read `casts.x == 0` for an action a
  previous proc in the same batch had just free-cast, while a condition
  driven by that same effect already read its new value. The tail is now
  refreshed per proc. Affects only configs whose proc `chance` reads sim
  state another proc mutates in the same batch.

- **EV mode's `on_crit` weight is measured before the
  cast's own procs.** `Mode::Expected` weights `on_crit` accumulation by
  the probability the hit crit; that query used to be deferred to its
  point of use, i.e. AFTER this cast's `on_cast`/`on_hit` procs had
  already fired — so a proc triggered BY a hit could retroactively raise
  that hit's crit weight even though its DAMAGE had been computed off the
  pre-proc build. One cast is now measured once, up front:
  `damage.stats`, `hits_per_use`, and the crit weight all come from the
  same overlay and the same effective phase. Affects only configs with an
  `on_cast`/`on_hit` proc that changes crit chance.

- **A resource's `max`/`regen_per_sec` is re-derived
  against the state that caused the refold.** Those expressions were
  evaluated against a slot tail whose freshness depended on which caller
  last happened to update it; `refresh_effective_state` now refreshes it
  itself, uniformly at every call site (buff applied, buff expired, phase
  boundary, initial fold). Affects only configs whose resource `max`/
  `regen_per_sec` names sim state rather than plain stats/conditions.

- **An `apply_buff` snapshot capture is frozen on BOTH action paths.**
  Found by the P7d review, and entirely within 0.3.0's own new surface —
  no 0.2.0 config can have been measuring it. A DAMAGING action froze its
  `damage.stats` overlay before running its `apply_buff` list, but a
  UTILITY action resolved the live effective build per entry, so the same
  two-entry list captured a different rate on each path and
  `TickObjective::snapshot`'s "before this application's own effects fold
  in" was false on the damaging one. The effective build is now captured
  ONCE before the list on both paths, and the clone is paid only when the
  list is non-empty. The asymmetry that REMAINS is deliberate and pinned
  both ways: within one list a `duration` EXPRESSION is sequential (it
  reads sim state, so a later entry sees earlier entries' stack counts)
  while a snapshot MAGNITUDE is frozen (it reads a build, captured once).
  That partition is two-way only if you leave CONDITIONS out of it, and
  they are a third axis — LIVE, not frozen. See "Frozen at the world the
  cast found" below for the correction.

- **`ProcDef::icd` is validated fail-closed at `sim::compile`.** It is a
  bare literal rather than a `NumOrExpr`, so it never went through P7b's
  evaluation-instant checks. Both bad values failed SILENTLY, and NaN
  failed in the worst direction: the ICD gate is `now < icd_ready_at`,
  false for every `now` once that deadline is NaN — so `icd: NaN` DELETED
  the internal cooldown instead of tightening it, turning a gated proc
  into an ungated one with no error anywhere. `icd` must now be finite
  and `>= 0`, with the same positioned error its neighbours produce.
  **Upgrade note:** this rejects a config that compiled in 0.2.0, but
  only one whose `icd` was NaN, infinite, or negative — none of which can
  be deliberate. Pinned by
  `a_non_finite_or_negative_proc_icd_is_a_compile_error`.

  **This does NOT close out the sim config's numeric validation**, and the
  entry should not be read that way. `BuffDef::contributions[].value` is
  still a bare `f64` that nothing checks — `sim::compile` clones it
  straight through, and `Plan` validates phase weights and phase uptimes
  but not contribution values — so a NaN there still returns `Ok(NaN)`
  total damage and an infinity still returns `Ok(inf)`, both silently.
  That gap ships in 0.3.0; it is recorded with its repro under 0.4.0 in
  `ROADMAP.md`. What `icd` was is the last unvalidated number that failed
  in the SAFETY-OFF direction (NaN deleting a gate rather than poisoning
  a result).

- **`SimReport::condition_uptime` is clamped to `[0, 1]` for buff-driven
  values.** A condition is an uptime FRACTION, and `Plan` clamps it to
  that range where it actually folds — but the executor's integrator read
  `BuffDef::conditions`' raw number, so a buff writing `{ "marked": 5.0 }`
  folded as `1.0` and REPORTED `5 ×` its live fraction. The diagnostic
  disagreed with the value the math used. `Sim::condition_value`'s
  scenario branch had always clamped; the buff branch now matches.
  **Report-only** — no damage, uptime or dps number moves, only the
  `condition_uptime` map, and only for a config that wrote a value outside
  `[0, 1]` in the first place. Pinned by
  `a_buff_driven_condition_uptime_is_clamped_like_the_value_that_folds`.

### Documented (behavior unchanged, but it was not written down)

Three composition rules that a config could hit in 0.2.0 and that no
public doc stated. None of them changes here; all three are now pinned so
that changing them later has to be deliberate.

- **`Trigger::OnHit` rolls once per damaging CAST, not once per hit.** The
  name says otherwise, and `hits_per_use: 5` still presents exactly one
  roll — weight `1.0` in EV, one draw in MC. A lucky-hit-style proc that
  should scale with a multi-hit skill is not expressible; fold the
  per-hit rate into `chance` by hand. Pinned in both modes by
  `on_hit_rolls_once_per_cast_not_once_per_hit`, and whether it SHOULD
  scale is an open 0.4.0 question in `ROADMAP.md`.
- **Two live buffs driving the same condition resolve by BUFF NAME
  order.** The alphabetically first live buff wins — not the strongest,
  not the most recently applied, and they are never summed. Renaming a
  buff can therefore change your number. Pinned, rename control included,
  by `two_buffs_driving_one_condition_resolve_by_buff_name_order`.
- **A proc-triggered free cast, and every DoT tick, stay EV-blended under
  `Mode::MonteCarlo`.** Both were v1 scope limits recorded only in a
  PRIVATE module doc, which never rendered on docs.rs while the public
  `Mode::MonteCarlo` said damage and crits are sampled with no exception.
  The caveats now live on the public type.

### Docs

- **A buff expiring on the cast grid.** New `sim` module-docs
  section on a long-standing (0.2.0, unchanged) consequence of `seq`
  ordering that costs damage silently: a `BuffExpire` sharing an instant
  with the `CastComplete` that would refresh it resolves FIRST, so the
  refreshing cast does not benefit from its own buff. The integrated
  column a reader would reach for does not show it. Both effects are now
  pinned as contrast runs, each changing exactly one duration:
  `poe2_triggers` at `shock: 2.0` instead of `2.5` reports the same 0.95
  uptime with bolt damage down 2175 → 1837.5; `poe2_charges` at `"4 +
  stacks"` instead of `"4.5 + stacks"` reshapes the cycle from 12/28 to
  15/25 casts and drops the total 11748 → 10875 while `avg_stacks` still
  reads exactly 2.25. Worth checking whenever a buff duration is an exact
  multiple of the refreshing action's cadence. Whether the ordering itself
  should change (a `CastComplete` arguably ought to out-rank a coincident
  `BuffExpire`) is an open 0.4.0 question in `ROADMAP.md`, explicitly not
  decided here.

- **"Frozen at the world the cast found" was too strong, and is
  corrected.** The `apply_buff` capture semantics were documented as a
  two-way split (sim state sequential / build frozen). There is a THIRD
  axis: CONDITIONS are LIVE, because `refresh_effective_state` rebuilds
  the effective phase on every application while the build clone stays
  put. So a snapshot capture DOES see a condition an earlier list entry
  drives, and list ORDER alone can change a captured DoT rate — pinned at
  a 2× swing with an identical reported uptime. Corrected in four places
  (`sim` module docs, `ActionDef::apply_buff`, `Sim::apply_action_buffs`,
  and the P7d entry above). Behavior is unchanged, and the property the
  freeze exists for is intact and now pinned in both list orders: the
  damaging and utility action paths agree.

- **The crate README describes the engine that exists.** It had not moved
  since 0.1.0: it presented `rtce` as evaluate-only, named three config
  tiers, and linked one example. It now covers all three fidelity levels,
  the sequencing tier, stacks/snapshot DoTs, and all six examples — the
  page crates.io and docs.rs actually render. The crate-level rustdoc
  gained the same material, and two module docs stopped describing the
  executor as future work.

## [0.2.0] — 2026-07-22

**P6 — sequencing: the timeline simulator.** A second way to answer "what
is this build worth?" alongside `Plan::evaluate`'s closed-form average: a
discrete-event executor over a priority-list rotation, ending in a
runnable Diablo 4 slice and computed (not asserted) uptimes.

- **Expression predicates.** `> < >= <= == !=` (returning exactly `0`/`1`)
  and `and(a,b)` / `or(a,b)` / `not(a)` functions, available everywhere
  the expression language already was — a comparison level sits between
  arithmetic and the top of the grammar, single-comparison only (no
  chaining), fail-closed positioned errors throughout.
- **`SimDef` + `Rotation`.** Two new config artifacts sitting beside
  `GameDef`: resources (capped pools with regen), actions (cast time,
  cooldown, resource cost/gain, an optional damage effect overriding
  `Plan` stats per cast), buffs (timed contribution/condition windows,
  optional DoT-tick objectives), and procs (chance-triggered, on an
  internal cooldown, applying a buff or casting a free action) — plus a
  SimC-style priority-list `Rotation`. `sim::compile` builds the extended
  sim symbol space (`time`, `duration`, resources, `cooldown.<action>`,
  `buff.<buff>`, `buff_remaining.<buff>`, `casts.<action>`, layered over
  the `Plan`'s own stats/conditions) and validates every cross-reference
  fail-closed (unknown actions/buffs/resources, proc effect arity,
  `damage_objective`/`tick_objective` objective membership, reserved
  words, flat-namespace collisions).
- **`sim::run` — one stepper, two modes.** A discrete-event queue
  (`CastComplete`, `BuffExpire`, `PhaseBoundary`, a unified `Wake` for
  cooldown/resource-affordability waits) drives the SAME decision loop
  under both `Mode::Expected` (deterministic, branch-blended exactly like
  `evaluate` — proven to agree with it EXACTLY on a degenerate config) and
  `Mode::MonteCarlo { iterations, seed }` (seeded independent timeline
  runs via a new zero-dependency in-crate PCG32 and `Plan`'s internal
  sampled per-phase evaluation,
  pooled into mean-field reports plus a `dps` `Distribution`). Only
  per-cast damage/proc OUTCOMES differ by mode; rotation timing never
  does. Procs fire via a deterministic accumulator in EV mode
  (`acc += chance`, fires at `acc >= 1`, ICD-gated) and by exact roll in
  MC mode.
- **`SimReport` — computed, not asserted.** Per-phase and total
  damage/dps, per-action casts/damage/share, COMPUTED buff and condition
  uptimes (an active buff's condition value wins over a scenario's static
  uptime while up, per the documented precedence rule), per-resource
  `time_starved`/`time_capped`, and proc fire counts — `Mode::MonteCarlo`
  adds a `Distribution` (mean/population-std/p10/p50/p90, nearest-rank
  percentiles) over the `iterations` per-iteration `dps` values.
- **`examples/diablo4_rotation.rs`.** A runnable Diablo 4 slice on top of
  the same committed gamedef `diablo4_basics` uses: mana, a Fireball
  spender / Firebolt generator pair, and a Frost Nova whose proc opens a
  computed `vulnerable` window — 60s EV run plus a 1000-iteration Monte
  Carlo run, hand-worked pins on both the cast cadence and the computed
  uptime (documented as a demonstration slice, not real game data).

## [0.1.0] — 2026-07-22

Initial release. Extracted from the proven patterns of `diablo4-calc`
and `poe2-calcs`; parity-proven against `diablo4-calc`'s 7 archetype
builds (bit-identical, the standing numbers 8,096.02 … 6,769.10), which
now runs solely on `rtce` in production, including in the browser via
WASM.

- **P1 — expression engine.** A small arithmetic language (`+ - * /`,
  unary minus, `min`/`max`/`clamp`/`floor`, parenthesized grouping)
  compiled through lex → parse → emit into a flat postfix `Program`
  evaluated over a slot array with a fixed-size stack — zero allocation
  on the hot path. Fail-closed throughout: unknown identifiers and
  syntax errors carry a byte position and never guess.
- **P2 — damage model.** `GameDef` (stat/bucket/event/pipeline registry),
  `BuildState` (one candidate's stat values and tagged contributions),
  and `Scenario` (weighted phases with condition uptimes) as `serde`
  types; `plan::compile` turns a `GameDef` into a `Plan`; `Plan::evaluate`
  folds contributions into buckets (sum / summed-group / product),
  enumerates event branches, and blends phases by weight — allocation-free
  once `EvalScratch` is set up.
- **P3 — a real game runs on config.** `diablo4-calc`'s Sorcerer damage
  model (T1–T10) reproduced entirely as `rtce` configuration, mutation-proven
  on both the independent and vulnerable-fold-gate axes.
- **P4 — parity proof.** All 7 of `diablo4-calc`'s archetype builds
  evaluate bit-identical through `rtce` and through `diablo4-calc`'s
  native engine; `diablo4-calc` then switches over (P4c) to run
  **solely** on `rtce` — its native damage math deleted, `calc::evaluate`
  a thin shim over an `rtce`-compiled plan, re-verified on wasm32.
- **P5 — search module.** `search::price` applies reversible `Move`
  sequences (`SetStat`, `AddContribution`, `RemoveContribution`) to a
  baseline `BuildState` without mutating it, evaluates each resulting
  candidate against a batch of scenarios, and `search::top_k` /
  `search::pareto` rank the results. Serialization-friendly by design so
  a driver can generate candidates out-of-process.
- **`Plan::explain()`.** A teaching path running the identical evaluation
  engine as `evaluate` with per-phase/per-stage/per-branch tracing turned
  on — allocates freely; the hot `evaluate` path never takes this branch.
- **Maturation.** `rustfmt` baseline; `#![warn(missing_docs)]` clean
  across both crates with a crate-level doctest; a runnable
  `examples/your_own_game.rs` walkthrough; MIT OR Apache-2.0 licensing
  with crates.io-ready package metadata; GitHub Actions CI (test +
  clippy + fmt).

[Unreleased]: https://github.com/benjamin-small/rpg-theorycraft-engine/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/benjamin-small/rpg-theorycraft-engine/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/benjamin-small/rpg-theorycraft-engine/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/benjamin-small/rpg-theorycraft-engine/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/benjamin-small/rpg-theorycraft-engine/releases/tag/v0.4.0
[0.3.0]: https://github.com/benjamin-small/rpg-theorycraft-engine/releases/tag/v0.3.0
[0.2.0]: https://github.com/benjamin-small/rpg-theorycraft-engine/releases/tag/v0.2.0
[0.1.0]: https://github.com/benjamin-small/rpg-theorycraft-engine/releases/tag/v0.1.0
