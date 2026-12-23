//! The central expert brain: one deterministic planner for every bot, the local brains as its
//! executors.
//!
//! With `[central] enabled`, the per-bot utility scoring and the LLM director stand down. A sweep
//! every `[central] tick_ms` (default 100 ms) gives each bot an ordered queue of *intents* (a goal
//! kind with a priority, a score and a reason); the local brain executes the queue head and reports
//! completions and failures back for replanning. The local reflexes stay: combat, survival,
//! potions, chat, incoming trades and the goal duties (events, deliveries, market deals) run
//! whatever the queue says.
//!
//! The expert rules live in [`planner`] and are pure: O(1) per bot over [`BotView`] (level, zone,
// traits, what the executor reports) and [`knowledge::Knowledge`] (the game data baked once from
//! the world: zones, their quest levels, the craft levels). A full sweep of 300 bots is a few
//! microseconds of table lookups; the LLM is never asked ([`llm.director`] is ignored in this
//! mode) and answers nothing but conversation — the local Ministral model is for chatting with
//! real players, Central is the planner.
//!
//! The executor's side ([`crate::bot::brain`]): take the head intent, start it as a goal, report
//! how it ended, repeat; an intent the bot cannot run now (cooling down, gated, pack in hand) is
//! skipped for the next one and returns with the next replan. A head that is more urgent than what
//! the bot runs interrupts the running goal — unless it is one a trade cannot stop (a voyage, a
//! dungeon, a fight its side counts on, an operator's forced goal is never touched).
//!
//! `[central] enabled = false` (the default) gives the decision back to the per-bot scoring; the
//! bus then stays empty and nothing else changes.

pub mod bus;
pub mod knowledge;
pub mod planner;

pub use bus::Bus;
pub use knowledge::Knowledge;
pub use planner::{BotView, Intent};

use crate::config::Config;
use crate::hub::Hub;
use crate::roster::SharedRoster;

/// One sweep of the central brain: refresh what every bot runs, replan the ones whose plan is due
/// (at most `[central] replan_per_tick` per sweep, round-robin), all within `tick_ms`. Called from
/// the sweep task in `main`; never blocks longer than the planner.
///
/// With `max_shards` above 1 the bots are split into that many groups processed one after the
/// other; the per-group work is already a fraction of the tick, and the split is where per-shard
/// workers would go if the single sweep ever outgrew one core.
pub fn sweep(hub: &Hub, k: &Knowledge, roster: &SharedRoster, cfg: &Config) {
    let started = std::time::Instant::now();
    let shards = cfg.central.max_shards.max(1) as usize;
    let views = collect_views(hub, roster);
    let policy = policy(cfg);
    hub.central.sweep(
        &views,
        unix_ms(),
        cfg.central.replan_per_tick.max(1) as usize,
        k,
        &policy,
        shards,
        cfg.central.replan_ms,
    );
    let took = started.elapsed();
    if took.as_millis() as u64 > cfg.central.tick_ms.max(1) {
        tracing::warn!(
            took_ms = took.as_millis() as u64,
            bots = views.len(),
            "the central sweep exceeded its tick budget"
        );
    }
}

/// The policy switches the planner works under, from the executor's config: the pvp switches
/// (`[pvp]`) and whether a bench job is a real option (`[crafting]` with an item). The goals
/// re-check everything at start; this only keeps the queue honest.
fn policy(cfg: &Config) -> planner::Policy {
    planner::Policy {
        pvp: cfg.pvp.enabled,
        warzone: cfg.pvp.warzone,
        gank: cfg.pvp.gank,
        crafting: cfg.crafting.enabled && cfg.crafting.item != 0,
    }
}

/// What every bot the hub knows looks like to the planner: the slot's snapshot (level, zone,
/// money, the goal the executor reports it is running) and the roster's temperament. Bots without
/// a snapshot yet are left to the bus's own memory.
fn collect_views(hub: &Hub, roster: &SharedRoster) -> rustc_hash::FxHashMap<u32, BotView> {
    let mut views = rustc_hash::FxHashMap::default();
    for slot in hub.slots() {
        let id = slot.id;
        let Some(entry) = roster.entry(id) else {
            continue;
        };
        slot.with(|g| {
            let s = &g.snap;
            views.insert(
                id,
                BotView {
                    id,
                    level: s.level,
                    hp_pct: s.hp_pct,
                    zone_key: s.zone_key,
                    money: s.gold,
                    dead: s.activity == pb_web::Activity::Dead,
                    has_house: s.has_house,
                    pos: [s.x, s.y],
                    temperament: entry.temperament,
                    // the rest comes from the executor's report, folded in by the sweep's
                    // replan (a bot that never reports plans as a healthy, unreported one)
                    ..BotView::default()
                },
            );
        });
    }
    views
}

/// Unix time in milliseconds (the same clock as [`crate::hub::unix_ms`]).
pub(crate) fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
