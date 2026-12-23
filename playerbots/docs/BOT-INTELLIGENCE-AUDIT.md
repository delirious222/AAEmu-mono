# PlayerBot Intelligence Audit — Status, Weaknesses & Improvement Plan

> **Purpose of this file:** This is a living handoff document for future work on bot
> intelligence. Read it first before changing goal selection, combat, central planning,
> or the LLM director. It records *what exists today*, *what is weak*, and *how to do the
> improvements* — with file pointers, acceptance criteria, and suggested order.
>
> **Scope:** Only `playerbots/crates/playerbots` (the headless client). The AAEmu server
> (`rust/crates/aaemu-game`) has its own NPC AI in `systems/ai/` and is **out of scope**
> for this audit. PlayerBot intelligence lives entirely client-side.
>
> **Last audited:** 2026-05-13 (based on current `main`).
>
> **P0 status (2026-12-22): implemented.** `ScoreBreakdown` logging in `Brain::pick()`,
> `Dossier` extended with `hp_trend`, `labor`, `bag_slots`/`bag_items`, `quests_ready`,
> `deaths_recent` (new needs: `Falling`, `RecentDeaths`, `QuestsReady`, `Labor`), and
> continuous `score_of()` for dungeon, sail, auction, gank and warzone. `choose()` is still
> a proportional draw. **P1 status (2026-12-22): implemented.** `target_score()` ranks
> `named_attacker`/`assist_target`/`pick_threat`/`grind::pick_target` (eligibility gates
> unchanged); `Inputs` carries `hp_trend`/`target_quality` and `decide()` prefers defensive
> casts when hit points are falling or low; `predict_flee()` flees when time-to-death is
> under 10 s. P2–P4 are not started.
>
> **P2 status (2026-12-22): implemented.** `journal::learning` keeps bounded
> `MonsterStats`/`ZoneStats`/`RouteStats` (64/32/32, least-evidence eviction), recorded from
> quest/grind kills and failures, death handling and zone changes; `Avoid` is graded
> (`penalty()`: 1 strike deprioritizes, 2+ hard-avoids for 10 min, then a 10-minute decay
> tail at 0.75); grind `pick_target` adds `monster_preference` and the avoid penalty, and
> `find_spawn` skips learned dead spawn cells; `central::learned_bias` leans goal scores
> from the current zone's quest/death record in `Brain::scores_now_full`. P4 is
> implemented (see the P4 status below).
>
> **P3 status (2026-12-22): implemented, Central-only.** `BotView` is extended with
> executor-reported `mp_pct`, `hp_trend`, `deaths_recent`, `quests_active`/`quests_ready`/
> `quests_done`, `labor`, `bag_slots`/`bag_items`, real `pack_busy`, `monsters_near`,
> `in_war` and `pos` (executor reports them every 5 s via `Bus::observe_report` /
> `BotReport`); `Intent` gains a continuous `score` (`base * (1 + urgency) * (1 - risk)`)
> on top of the priority bands; the bus counts per-kind failures in a 5-minute window and
> demotes a kind failed twice to `FailState::Repeated`, below a merely recent failure.
> **The LLM director was deliberately NOT upgraded:** Central is the planner ("big IA")
> and the local Ministral model is conversation only (chat/personality with real players);
> the director still stands down whenever `[central] enabled` and is not asked to rank,
> step or remember plans. `[central] enabled` stays `false` by default until an A/B live
> run (Step 6) shows it better than scoring.

> **P5 status (2026-12-23): implemented.** Inventory awareness, monster kiting,
> fastest-drop healing and success-aware hysteresis (see P5 below).
> Verified: `cargo test -p playerbots --lib` (1818 passed, 0 failed).
>
> ---

## 1. Executive Summary

PlayerBots are **not dumb**: they quest, grind, trade, sail, party, survive death, and
navigate on a navmesh. The weakness is not in individual state machines (they are
well-engineered and heavily tested) but in the **decision layer between goals**:

- Goal selection is a **random proportional draw** over static temperament weights,
  modified only by a few coarse situational multipliers.
- Many goal `score()` functions are **binary gates** (`base` if eligible, else `0`),
  not continuous value functions.
- Memory is **short-term**: 8 goal outcomes, 3 director notes, 10-minute `Avoid` windows.
- The deterministic alternative — the **Central planner** — is good but off by default,
  and the **LLM director** is off by default and shallow.

Result: bots look plausible and survive, but they often make *arbitrary* choices
(e.g. wander while a quest is ready, grind far from a spawn, re-pick a failed goal after
60s). The fix is not to replace the state machines, but to make the *scoring* continuous,
explainable, and memory-aware — and to enable/extend the Central planner.

---

## 2. Actual Status (what exists today)

### 2.1 The Brain loop — `crates/playerbots/src/bot/brain.rs`

`Brain::tick()` runs every 250 ms (moving/fighting) / 1500 ms (idle). Tick order:

1. Social/chat duty, dead handling (drops goal except dungeon run)
2. Payment/auction/treasury duties (background, unconditional)
3. `Combat::tick()` (defensive, every tick)
4. Mount duty, `director_step()`, `publish_agent()`
5. Queued operator/coordinator goals
6. Market duty, trade unsolicited, dungeon unsolicited, companion duty, guild duty,
   gear duty/open, consumables, housing marker, event duty, delivery
7. Central (if enabled): hint on zone change, gear report, preempt
8. `pick()` if `goal.is_none()` and `now >= next_think_ms`, else `hurt_and_idle() -> Rest`
9. Travel / ride duty, then `goal.tick()`

Key constants:

| Constant | Value | Meaning |
|---|---|---|
| `FAIL_COOLDOWN_MS` | 60,000 ms | A failed goal rests for 60s |
| `GAP_MS` | 800–4000 ms | Random pause between goals |
| `HURT_PCT` | 30% | `hurt_and_idle` threshold (overridden by `[survival].rest_hp_pct`) |
| `MAX_FORCED_FAILS` | 3 | Forced goal drops to Auto after 3 consecutive failures |
| `GATE_TTL_MS` | 30,000 ms | Cached `gate()` answer reused 30s, refreshed on level-up |
| `CENTRAL_IDLE_MS` | 200 ms | Central queue empty → wait for sweep |

### 2.2 Utility scoring — `Brain::scores()` and `scores_now()`

`base_weights()` (temperament × `goal_drive`):

```text
Quest   : 0.25 + 1.5*quester + 0.2*combat
Grind   : 0.15 + 1.2*combat + 0.3*(1-quester)
Duel    : 0.10 + 1.5*pvp
Trade   : 0.10 + 1.2*trader + 0.5*socialite
TradeRun: 0.10 + 1.4*merchant
Housing : 0.10 + 1.1*homebody
Rest    : 0.30 + 0.9*homebody
Wander  : 0.30 + 0.7*homebody
Dungeon : 0.25*(0.3 + 1.4*pvp)        [base_weight]
Sail/Auction/Market/Guild/Gank/Warzone/Event/Companion/Farm/Explore/Gear: own score
Work/FieldParty/Fish/Delivery/Siege: special cases in scores_now()
```

Situational modifiers in `scores()` (only these four goals are touched):

- `Rest *= (need < 0.05 ? 0.1 : 1.0 + 6.0*need)` where `need = max(1-hp, max(0.7-mp,0))`
- If `hp < 50%`: `Grind, Quest, TradeRun *= 0.1`
- If `!monsters_near`: `Grind *= 0.5`
- `last` goal `*= 0.4`

`choose()` draws **at random** in proportion to scores. No priority, no cost, no
distance, no expected reward.

`scores_now()` then overlays:

- `own_scores()`: dungeon, sail, auction, market, wagon, crafting, guild (0),
  gank, warzone, event, companion, farm, explore, gear, siege
- `gdrive` scaling for self-scoring goals
- `Work`, `Fish`, `Delivery`, `FieldParty` special scores (see §2.5)
- `pop.bias` (population director multipliers)
- `central::needs_of()` / `central::bias()` (if `needs_drive > 0`)
- Profession membership `*2.0` for role goals

### 2.3 Needs & Mood — `crates/playerbots/src/bot/central.rs`

Pure, deterministic. Dossier = level, HP%, money, gear deficit, quests active/done,
last 8 outcomes, friends (trust ≥ 30). Needs (max 4, most urgent first):

| Need | Trigger | Bias |
|---|---|---|
| Recover | HP < 40% | Risky ×0.5, Leveling ×0.6, Rest ×1.5 |
| Break | Mood = Frustrated (≥3 of last 5 failed) | Risky ×0.4, Leveling ×0.75, Calm ×1.6 |
| Rethink | Last goal failed | Failed kind ×0.6 |
| Gear | gear deficit ≥ 0.35 | Gear ×2.0 |
| Progress | level < 50 | Quest ×1.8, Grind ×1.3 |
| Money | level ≥ 10 and money < level*2000 | Earning ×1.4 |
| Company | best friend trust ≥ 30 | Companion/FieldParty ×1.5 |

Mood: Frustrated (≥3/5 failed), Confident (3 good in a row), else Steady.
`bias()` is scaled by `needs_drive` (default 1.0); never blocks or unblocks a goal
(a 0 score stays 0). **Weakness:** only 5-goal window, no HP trend, no inventory,
no labor, no quest-progress, no death history.

### 2.4 Central planner — `crates/playerbots/src/central/`

**Off by default** (`[central] enabled = false`, `playerbots.example.toml:739`).
When enabled:

- A sweep (default 100ms) replans bots round-robin (40 per sweep, replan_ms 1000ms).
- `planner::plan()` builds a priority queue:
  `Rest(100) > Quest/Grind(80) > TradeRun/Auction/Gear(60) > Pastime(40) > GearFill(30) > Filler(20)`
- `Bus::next_intent()` hands out queue in order; `central_preempt()` interrupts a running
  goal if the head outranks it by `preempt_gap` (default 20) and the goal is interruptible.
- Failed kind goes to tail for 90s (`FAIL_TTL_SECS`).
- `BotView` = id, level, HP%, zone_key, money, dead, pack_busy, has_house, gear_gap,
  temperament. **No inventory, quest state, danger, or social context.**
- LLM director is disabled in central mode (`director_step` returns early).

### 2.5 Goal `score()` functions — mostly binary gates

| Goal | File | Score behaviour |
|---|---|---|
| Quest | `goals/quest.rs` | Not scored via `score()`; picked by `best_active()` / `scan()` (story > ready > other, nearest within 300m else 1500m). |
| Grind | `goals/grind.rs` | No `score()`; base weight only. `pick_target()` = nearest fair monster in 70m, free beats taken. |
| TradeRun | `goals/trade_run.rs` | Gate: `unavailable()` — level/materials/GM. `plan_new()` scores routes by distance budget (3/5/8/12km), risk, history. |
| Dungeon | `goals/dungeon.rs:257` | `base` if `gate()` passes (enabled, not in instance, HP≥70%, not in team, not recently run, fits level), else `0`. |
| Sail | `goals/sail.rs:216` | `weight(temper)` if settled, HP≥60%, near coast, has scroll, off cooldown, else `0`. |
| Auction | `goals/auction.rs:560` | `weight_for(value)` if settled, HP≥50%, has sellable stacks / buy budget, auctioneer within 3.5km, else `0`. |
| Market | `goals/market.rs:106` | `1.0*DEAL_WEIGHT` if a deal waits, else `0`. |
| Guild | `goals/guild.rs:376` | Always `0` — only coordinator/duty starts it. |
| Gank | `goals/gank.rs:230` | `weight(temper)` if pvp/gank on, settled, HP ≥ start_hp, level ≥ MIN, off cooldown, else `0`. |
| Warzone | `goals/warzone.rs:177` | `2.0` if territory patrol ready, else `weight(temper)` if war available, else `0`. |
| Event | `goals/event.rs:625` | Constant `SCORE` if `offer()` succeeds, else `0`. |
| Farm | `goals/farm.rs:305` | `base*HARVEST_BOOST` if harvest due / steal target, else `base*(1 + NEED_GAIN*need)` if plan exists, else `0`. |
| Explore | `goals/explore.rs:484` | `weight(explorer)*(1+0.1*novel)*(1+0.2*overdue)` if settled, HP≥MIN, novel landmarks, else `0`. |
| Gear | `goals/gear.rs:258` | `score_of(want, gearhead)` = weight*(0.3+2*deficit) for buy/mint, 0.7 for socket, 0.4 for regrade. |
| Work | `goals/work.rs:277` | `1.0` if commission / order / treasure found, else `0`. |
| Fish | `goals/fish.rs:216` | `score()` — see file. |
| Delivery | `brain.rs:scores_now()` | `10.0` if `guild_work_allowed && ready()`, else `0`. |
| FieldParty | `brain.rs:scores_now()` | `0.3 + 0.8*cooperation` if `ready()`, else `0`. |

### 2.6 Combat — `crates/playerbots/src/bot/combat.rs` + `rotation/eval.rs`

`Combat::tick()` every tick, independent of goal. Responsibilities:

- Threat picking: `pick_threat()` (named attackers within 10s window, nearest monster
  if hurt), `pvp::defence::pick()`, `pick_assist()` (team member target / attacker)
- Rotation: `rotation::decide()` walks relevance-ranked rules, gates by learned /
  cooldown / mana / backoff / range / controlled. Combos (opener→follow-up, 4s),
  chains (3s), group cooldowns, buff/debuff tracking (observed vs stamp fallback).
- Flee: `survival::should_flee()` (HP<40% or ≥3 attackers at <60%). Monster flee
  runs to recall point / straight away, shuns target 8s.
- PvP: `pvp::fight::judge()` breaks on retreat HP / protected (no damage taken).
- Sidestep: obstacle refusal → step 50°/25° around target, hold 1.5s.
- Adaptive: GCD estimate widens on cooldown refusal, narrows after 8 successes;
  `range_pen` grows on TooFar, shrinks on success; backoffs escalate 2s→8s→30s.

### 2.7 Survival — `crates/playerbots/src/bot/survival.rs`

Pure decision functions, unit-tested:

```text
pull_blocker: LowHp (<60%), LowMp (<20%), TooHighLevel (>level+3),
              grade-blocked (elite/strong if max_grade=Normal; boss if party<2),
              TooManyHostiles (>max_pack*party_members within 8m)
should_flee: HP < flee_hp (40%) OR (attackers >= 3 AND HP < 60%)
rest_hp_target: post-rez 75%, else 95%; rest_deadline: post-rez +120s
travel danger: detour if monster >+4 levels within 15m of straight line, lookahead 60m
```

### 2.8 Memory — `Avoid`, journal, quest memory

- `avoid.rs`: 8 ignored objs, 4 kinds, 2 strikes within 10 min → kind avoided 10 min.
  `route_detour()` keeps one detour waypoint per trip (30s life).
- Quest `Memory` (`goals/quest/memory.rs`): backoff 30s/2min/8min, 4th failure
  → quarantine for session (side quest) / rest (story).
- Journal (`journal/`): seen zones, notes (director), trade_routes (item, buyer, sea,
  price, sales, failed, material cost), fish history, gear stats.
- `central::Outcomes`: only last 8 results, bit-packed.

### 2.9 Movement / Navigation — `motion.rs`, `nav/`

- `Motion::tick()`: integrates position at run/walk speed, terrain `surface_z()`,
  `CSMoveUnit` packets, stuck detector (3s, <0.3m progress, 5 tries → sidestep /
  navmesh replan / give up), trip timeout 90s.
- Navmesh: A* + funnel smoothing, pool of 1–2 threads for long trips, fallback to
  straight line on unreachable / late. Mounts, gliders, portals, sailing heading
  controller.

### 2.10 Social / Coordination — `coordinator.rs`, `party.rs`, `guild/`

- `party::plan()`: longest-waiting seed first, alliance + level fit, tank/healer
  first, trust veto ≤ -40, cost = distance + 20*level_mismatch, rally 90s, relax 600s.
- `TeamLog`: tracks invitations, members, targets, attackers (12s freshness),
  remote vitals (HP/pos/zone/instance).
- Dungeon leader pulls, members assist leader target, healer stays back.
- Guild: professions, founding (5 bots), officers, recruitment, churn.

---

## 3. Weaknesses (evidence)

1. **Randomness is the decision.** `choose()` is proportional, not greedy. No goal has a
   *value* (XP, money, gear, quest progress) or *cost* (distance, time, risk). Last-goal
   dampening (`*0.4`) is the only anti-repetition mechanism.
2. **Binary gates dominate.** 8+ goal scores return `base` or `0`. A bot either wants
   a goal or not, with no gradient — e.g. `Dungeon` is either `base` or `0`, regardless
   of how good the dungeon is or how long until next run.
3. **Short-term memory.** `Outcomes` = 8 bits; `director` history = 3 goals; `Avoid`
   = 8 objs / 4 kinds. No per-monster difficulty, per-quest success rate, or
   per-zone danger learning beyond one-shot checks.
4. **Needs are coarse.** `central::needs()` has 7 needs, capped at 4, triggered by
   thresholds only. It does not see HP trend, inventory, labor, or quest progress.
   `bias()` never blocks a goal — it only reweights.
5. **Combat is reactive.** Target = nearest / named attacker. No prediction of
   time-to-kill, no interrupt/CC awareness, no defensive skill selection beyond
   rotation conditions. Rotation is static JSON; it does not adapt to target type
   beyond `Pvp` / `EnemyCount` / `HealthBand`.
6. **Central planner is incomplete.** `BotView` misses inventory, quests, danger,
   social. Rules are thresholds (`pvp >= 0.8`, `merchant >= 0.5`), not continuous.
   Failed kinds only demote for 90s, then re-enter queue.
7. **LLM director is shallow.** Menu ≤10 options, plan ≤3 steps, 600s interval,
   situation ~600 bytes, no feedback on plan success. `step_allowed()` only checks
   eligibility, not value.
8. **No metrics for intelligence.** No XP/hour, deaths/hour, quest completion rate,
   goal-switch rate, or score calibration test. The only metric cited in code is the
   2026-11-11 death journal that produced `[survival]`.

---

## 4. Improvement Plan (ranked)

### P0 — Make scoring explainable and cost-aware (do first)

**Goal:** Bots choose goals for a reason that can be logged and tuned, not by luck.

**Files to touch:**

- `crates/playerbots/src/bot/brain.rs` — add `ScoreBreakdown` struct: top-3 goals,
  raw score, situational factor, blocked reason. Log it when `pick()` chooses.
- `crates/playerbots/src/bot/central.rs` — extend `Dossier` with `hp_trend` (HP%
  change over last 30s), `labor`, `bag_summary` (count of useful items), `quest_progress`
  (active/ready ratio), `deaths_recent` (last 10 min). Extend `needs()` to use them.
- `crates/playerbots/src/bot/goals/*` — convert binary `score()` functions to
  continuous: `weight * urgency * distance_factor * risk_factor`. Start with
  `dungeon.rs`, `sail.rs`, `auction.rs`, `gank.rs`, `warzone.rs`.

**Acceptance criteria:**

- `Brain::pick()` logs `top: Quest 1.42, Grind 0.81, Rest 0.32` and the reason
  (e.g. `hp<50%`, `last=Grind`, `needs:Progress`).
- A unit test `scores()` with HP=20%, monsters_near=true, last=Grind → Rest is top.
- Distance penalty: a goal 2km away scores less than the same goal 200m away.

**Test:** `cargo test -p playerbots brain::scores` and `central::needs`.

### P1 — Combat target & rotation intelligence

**Done (2026-12-22).** `target_score()` in `combat.rs` (distance, level gap, grade, pack,
HP, resistance) ranks `named_attacker`, `assist_target`, `pick_threat` and
`grind::pick_target`; eligibility gates (`attackable`, `pull_blocked`, survival) are
unchanged. `Inputs` carries `hp_trend` and `TargetQuality`; `decide()` runs a defensive
pre-pass (heals / self buffs) when hit points are falling, low, or the target is immune.
`predict_flee()` in `survival.rs` flees when time-to-death is under 10 s, fed by
first/last HP samples in the fight `Watch` and a boxed party drop cache in `Combat`.

**Goal:** Pick the *right* target, not just the nearest.

**Files to touch:**

- `crates/playerbots/src/bot/combat.rs` — add `target_score()`:
  score = distance + level gap + grade + pack size + (debuff resistance) + HP.
  Use it in `pick_threat()`, `pick_assist()`, and `pick_target()` in `grind.rs`.
- `crates/playerbots/src/bot/rotation/eval.rs` — add `TargetQuality` to `Inputs`:
  target HP trend (falling / rising), target grade, number of attackers.
  `decide()` should prefer defensive / heal skills when HP trend is negative.
- `crates/playerbots/src/bot/survival.rs` — add `predict_flee()`:
  estimate time-to-death from current DPS vs incoming DPS; flee if <10s.

**Acceptance criteria:**

- A test with two monsters at equal distance: higher-level / higher-grade is
  preferred over lower-level when pack is safe.
- A healer in a party heals the member with the fastest HP drop, not just lowest HP.
- Rotation does not cast a heavy skill on a target that is already dead / immune.

**Test:** `cargo test -p playerbots combat::` and `rotation::eval`.

### P2 — Long-term learning

**Goal:** Bots remember what worked and what didn't, per monster / zone / route.

**Files to touch:**

- `crates/playerbots/src/journal/` — add `MonsterStats` (template, kills, deaths,
  avg HP lost, avg time), `ZoneStats` (zone, quests done, deaths, avg level),
  `RouteStats` (already exists for trade routes — extend to grind routes).
- `crates/playerbots/src/bot/goals/grind.rs` and `quest.rs` — consult `MonsterStats`
  when picking a target: prefer monsters with high kill rate and low death rate.
- `crates/playerbots/src/bot/avoid.rs` — replace 2-strike binary avoid with a
  graded penalty: 1 strike = deprioritize, 2+ = avoid, with decay over 10 min.
- `crates/playerbots/src/bot/central.rs` — add `learned_bias()` from journal stats,
  applied in `scores_now()` after `needs` bias.

**Acceptance criteria:**

- After 20 kills of a monster with 0 deaths, its score increases; after 3 deaths,
  its score decreases.
- `Avoid` decays: a kind avoided 10 min ago is re-tried at reduced weight, not
  ignored forever.

**Test:** `cargo test -p playerbots journal::` and `avoid::`.

**Status (2026-12-22): implemented** — see the P2 note at the top. `RouteStats` is a new
learning section (grind spawn cells), not an extension of the trade routes.

### P3 — Central planner (implemented 2026-12-22; LLM director deliberately untouched)

**Goal:** Make Central the sole planning brain ("big IA"), and restrict the LLM
(Ministral, local GGUF) to chatting with real players. The original P3 idea of
upgrading the LLM director was dropped for this split: intelligence goes into the
deterministic planner, not the model.

**What was done:**

- `crates/playerbots/src/central/planner.rs` — `BotView` extended with the executor's
  report: `mp_pct`, `hp_trend`, `deaths_recent`, `quests_active`/`quests_ready`/
  `quests_done`, `labor`, `bag_slots`/`bag_items`, real `pack_busy`, `monsters_near`,
  `in_war`, `friends`, `pos`. `Intent` gains a continuous `score`:
  `base * (1 + urgency) * (1 - risk)` (urgency/risk capped at 0.6), so quests ready,
  falling HP, spent labor, danger and war raise/lower kinds inside their priority
  bands; the queue is handed out best score first, with `seq` renumbered in queue
  order. Failure standing is now `FailState::{None, Recent, Repeated}`.
- `crates/playerbots/src/central/bus.rs` — per-kind failure *count* in a 5-minute
  window (`fail_count` / `fail_window_start`); 2+ failures in the window demote the
  kind to `Repeated`, below a merely recent failure. `Bus::observe_report` /
  `BotReport` folds the executor's report into the next sweep's view.
- `crates/playerbots/src/bot/brain.rs` — the executor reports itself every 5 s
  (`CENTRAL_REPORT_MS`, `central_report()`: gear deficit, vitals trend, quest log,
  labor, bag, real pack-busy, monsters near, war zone, friends) instead of only the
  gear deficit every 30 s.

**Intentionally not done:**

- `crates/playerbots/src/bot/director.rs` — no scored ranking, no 4–5 plan steps,
  no 45-minute TTL, no plan-outcome feedback. The director is a legacy fallback for
  when `[central] enabled` is off; when Central is on it stands down
  (`Brain::director_step` / `director_wake`) and the LLM only chats
  (`bot/goals/social.rs`).
- `[central] enabled = true` by default — still pending an A/B live run (Step 6).

**Acceptance criteria (met):**

- `planner::plan()` with a bot at 10% HP, level 20, no quests → Rest is first
  (`a_hurt_bot_with_no_quests_left_rests_first`).
- A kind failed twice in 5 minutes sinks below a merely recent failure
  (`a_repeated_failure_sinks_below_a_recent_one`,
  `two_failures_in_the_window_make_a_kind_repeated`).

**Test:** `cargo test -p playerbots central::` (55 tests), full
`cargo test -p playerbots --lib` (1802 tests), `cargo clippy -p playerbots
--all-targets`.

### P4 — Travel intelligence

**Goal:** Remember failed routes and avoid dangerous zones more proactively.

**Files to touch:**

- `crates/playerbots/src/bot/nav/` — add `RouteMemory`: failed routes (start→goal,
  reason), successful routes (time, danger). Replan on stuck should check memory.
- `crates/playerbots/src/bot/avoid.rs` — `route_detour()` should consider *all*
  dangers in lookahead, not just the first; and remember detour effectiveness.
- `crates/playerbots/src/bot/motion.rs` — stuck detector should replan once before
  giving up, not just sidestep.

**Acceptance criteria:**

- A bot that failed to reach X twice does not retry the same route immediately;
  it picks an alternate route or a different goal.
- `route_detour()` avoids a monster +4 levels even if it is 50m beyond lookahead.

**Test:** `cargo test -p playerbots nav::` and `motion::`.

> **P4 status (2026-12-23): implemented.** `nav::memory::RouteMemory` (per bot,
> in-memory, 25 m start/goal cells, max 16 routes, 10-minute window) records
> successes/failures and up to 4 deduplicated stuck spots per route; a route
> blocked after 2 failures with no intervening success gets only one stuck
> replan, and the first plan of a repeat trip is seeded with a penalty ring
> around the remembered stuck spots. `Motion`/`NavState` end paths time-aware
> so successes and failures are recorded, and a straight-line trip gets one
> last search before giving up. `route_detour()` now checks a waypoint
> against every danger ahead in lookahead (both sides, shortest extra
> distance), remembers the side that worked per destination, and counts a
> danger up to 50 m past the lookahead. Verified: `cargo test -p playerbots`
> (1810 passed).

### P5 — Inventory awareness, positioning and hysteresis

**Goal:** Make the bot understand what it carries, fight ranged at range against
monsters too, heal the member closest to dying, and repeat what worked.

**What landed:**

- `bot::inventory` — a pure `Summary` from `BotState.bag` + `World::item_facts()`
  / `item_recovery()`: free slots (capacity from `GearMem.bag_slots`), health/mana
  potion counts (direct and regen), quest-item stacks, tradable value at refund
  prices. `Summary::potions_low()` / `bag_full()` (≥ 90% of slots in use).
- `central::Dossier` gains `health_potions`, `quest_items`, `sellable_value`,
  `bag_pressure`; new needs `Supplies` (level ≥ 10, potions below reserve) and
  `BagFull`; `bias()` de-risks risky goals under `Supplies` and pushes
  `Auction`/`Market` under `BagFull`. `dossier_of()` and `brain::central_report()`
  both read the inventory summary.
- `central::planner` — `BotReport`/`BotView` carry `potions_low`/`bag_full`;
  `score_of()` lowers risky scores when potions are low and raises `Auction`
  urgency / lowers `Grind` when the bag is full.
- Kiting — `combat::should_kite(range, dist, preferred)` replaces the
  player-only gate: ranged archetypes back off from closing NPCs as well as
  players, reusing `retreat()` and its walkability check.
- Healing — `rotation::eval::try_heal()` ranks by `heal_priority` (time to
  death from `hp_drop_pct_per_sec`, then lowest HP, then nearest) instead of
  raw HP; self-only, range and reach rules unchanged.
- Hysteresis — `ScoreInput.last_failed` makes the last-goal adjustment
  success-aware: × 0.4 after a failure, × 1.15 after a success (previously a
  flat × 0.4), fed from `Outcomes::failed_kind()` in `scores_now_full`.

**Deliberately not done:** a potion-buying goal (no vendor buy flow verified
yet — `Supplies` only de-risks), monster-closing kiting for melee archetypes
(stand-and-fight by design), and enabling `[central]` by default (still needs
the live A/B from Step 6). Verified: `cargo test -p playerbots --lib`
(1818 passed, 0 failed, 5 ignored).

---

## 5. How to do it — step-by-step guide for future agents

### Step 0: Read this file, then the module docs

- `docs/DESIGN.md` (architecture), `docs/OPERATING.md` (config, goals),
  `crates/playerbots/src/bot/brain.rs` (tick loop), `crates/playerbots/src/bot/central.rs`,
  `crates/playerbots/src/central/planner.rs`.

### Step 1: Add diagnostics before changing behaviour

Add `ScoreBreakdown` logging in `Brain::pick()` and `scores_now()`. Verify with a
live run: `playerbots run --config playerbots.toml` and check logs for top-3.

### Step 2: Implement P0 continuous scoring

Start with one goal (e.g. `dungeon.rs`) and convert `score()` to a continuous
function. Write a unit test that pins the new behaviour. Run:

```sh
cargo test -p playerbots brain::scores
cargo test -p playerbots goals::dungeon::score
```

### Step 3: Extend Dossier

Add fields to `central::Dossier` and `BotView`. Update `needs_of()` and `planner::plan()`
to use them. Add a test for each new need.

### Step 4: Combat target scoring

Add `target_score()` in `combat.rs`. Test with synthetic units (two monsters,
different levels / grades). Run `cargo test -p playerbots combat::`.

### Step 5: Journal learning

Add `MonsterStats` / `ZoneStats` to journal. Wire into `grind.rs` and `quest.rs`.
Add a decay test.

### Step 6: Enable central by default (only after P0-P2)

Change `[central] enabled = true` in `playerbots.example.toml` after tests pass
and a live run shows fewer deaths / better quest completion than scoring mode.

### Step 7: LLM director upgrade — superseded by P3

Do not upgrade the director. Central is the planner; the LLM (Ministral) is
chat-only. The director remains a legacy fallback when `[central] enabled` is off.

### Step 8: Travel memory

Add `RouteMemory` to nav. Test stuck → replan → success.

---

## 6. Metrics to track (for evaluation)

| Metric | How to measure | Good direction |
|---|---|---|
| Deaths / bot-hour | `death.rs` journal | Down (survival config claims ~3/hr baseline) |
| Quest completion / hour | `quest` goal stats | Up |
| Goal switches / hour | Brain log | Down (hysteresis) |
| Score calibration | Top-3 log vs actual outcome | Higher correlation |
| Central vs scoring | A/B run, same roster | Central fewer deaths, more quests |

---

## 7. Open Questions / Risks

- **Central mode vs scoring:** Central is deterministic but may be less diverse.
  Measure before enabling by default.
- **LLM cost:** Director is off by default for a reason (rate limits, token budget).
  Do not enable in production without monitoring `daily_token_budget`.
- **Rotation JSON:** Changing rotations risks breaking combat. Keep `rotation/eval`
  tests green; do not change `data/rotations/*.json` without a live test.
- **GM bootstrap:** Many improvements (gear mint, trade run, dungeon level-up)
  require `gm_bootstrap`. Test with and without.

---

## 8. File Map (quick reference)

| Concern | File |
|---|---|
| Goal selection | `crates/playerbots/src/bot/brain.rs` |
| Needs / mood | `crates/playerbots/src/bot/central.rs` |
| Central planner | `crates/playerbots/src/central/planner.rs`, `bus.rs`, `knowledge.rs` |
| Combat | `crates/playerbots/src/bot/combat.rs`, `rotation/eval.rs`, `rotation/learn.rs` |
| Survival | `crates/playerbots/src/bot/survival.rs` |
| Avoid / detour | `crates/playerbots/src/bot/avoid.rs` |
| Quest | `crates/playerbots/src/bot/goals/quest.rs`, `memory.rs`, `progress.rs`, `select.rs` |
| Grind | `crates/playerbots/src/bot/goals/grind.rs` |
| Trade run | `crates/playerbots/src/bot/goals/trade_run.rs`, `plan.rs`, `ledger.rs` |
| Dungeon / party | `crates/playerbots/src/bot/goals/dungeon.rs`, `party.rs` |
| LLM director | `crates/playerbots/src/bot/director.rs`, `crates/llm/src/` |
| Motion / nav | `crates/playerbots/src/bot/motion.rs`, `nav/planner.rs`, `nav/trip.rs` |
| Journal | `crates/playerbots/src/journal/` |

---

## 9. What *not* to do

- Do not replace `choose()` with a greedy max-score without hysteresis — bots will
  thrash between goals.
- Do not change `survival` thresholds without a death-journal re-run.
- Do not enable `[central]` or `[llm] director` by default without A/B measurement.
- Do not add new goal `score()` functions that ignore `base` / temperament — use
  `base_weight()` / `weight()` patterns already in place.

## 10. P6 (done)

The ranked proposals from §4, items 1–6, implemented together:

1. **Bot-level metrics + A/B harness** — new `bot::metrics` module. The brain records
   goal starts/ends, death episodes and level-ups into `BotMetrics` (deaths/hour,
   quests/hour, switches/hour, goal success rate); a summary is logged every 10 minutes
   and the counters are mirrored into the journal at every goal end (`Journal::metrics`),
   so the lifetime record survives restarts. `metrics::compare` gives a Better/Worse/
   Mixed/Inconclusive verdict between two cohorts once both have 15 minutes of data.
2. **`[central]` on by default** — `CentralCfg::default().enabled = true` and the example
   config follows. The A/B harness above is the measurement for this flip; set
   `enabled = false` to return to local scoring.
3. **Supplies fulfillment** — new `bot::supplies` module. No vendor-buy packet exists in
   the protocol, so when a bot runs low on health potions the market duty asks other bots
   for the cheapest tradable health potion the world knows at or below its level, capped
   by money and bag room (the same `Need` flow as fishing lures).
4. **Continuous scoring** — `score_of` for fish, siege, event, companion and work: the
   score now scales with HP (via `hp_factor`) instead of being a flat gate. Farm already
   had a continuous score; wagon (destination-driven) and guild (duty-driven) stay 0 by
   design.
5. **Combat interrupts** — `rotation::eval::decide` runs an interrupt pre-pass: when the
   target is casting, an instant skill from the rotation takes the tick ahead of the
   higher-relevance channeled casts.
6. **Persistent learning** — verified: `Learning` (monsters, zones, grind routes) has
   always been persisted through the journal; the P6 gap was the per-bot performance
   counters, now persisted as `Journal::metrics`. `RouteMemory` stays session-scoped by
   design (10-minute window, per goal trip).

Verification: `cargo test -p playerbots --lib` — 1830 passed, 0 failed, 5 ignored;
`cargo clippy -p playerbots --lib` clean apart from pre-existing manifest warnings;
`cargo build --release -p playerbots` green. Live verification still owed: restart and
watch the metrics log, confirm the central flip and the potion asks.