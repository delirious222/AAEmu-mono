//! The bus: the queues the central planner hands to the executors, and what comes back.
//!
//! One [`Bus`] lives on the hub. The sweep writes plans into it; each bot's brain reads its head
//! intent ([`Bus::next_intent`]), starts the goal, and reports how it ended ([`Bus::ended`]). The
//! brain's calls are a few map operations under one mutex; the sweep holds the same mutex once
//! per tick. A failure is recorded with the number of times the kind failed inside its window,
//! so the planner can sink a repeated failure below a single bad luck, and the executor reports
//! what it knows about the bot itself (gear deficit, quests ready, labor, danger) for the bus
//! to fold into the next sweep's view.

use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;

use crate::bot::cmd::GoalKind;

use super::knowledge::Knowledge;
use super::planner::{self, BotReport, BotView, FailState, Intent};

/// Bots the hub no longer lists lose their queue after this long (milliseconds).
const FORGET_AFTER_MS: u64 = 60_000;

/// What the central knows about one bot.
#[derive(Debug, Default)]
struct BotPlan {
    /// The queue, best first (empty until the first sweep that covers the bot).
    plan: Vec<Intent>,
    /// The queue position the next [`Bus::next_intent`] hands out.
    cursor: usize,
    /// The seq of the intent the executor said it started (0 = none).
    started: u64,
    /// Unix seconds of the last failure of each goal kind (0 = none); a recently failed kind goes
    /// to the tail of the next plan.
    failed_at: [u32; GoalKind::COUNT],
    /// Unix seconds of the first failure of the kind in its current window (0 = no window).
    fail_window_start: [u32; GoalKind::COUNT],
    /// Failures of the kind in the current window.
    fail_count: [u8; GoalKind::COUNT],
    /// Unix milliseconds of the last plan.
    planned_at: u64,
    /// The executor saw the situation change (a new zone, hurt): replan out of turn.
    hint: bool,
    /// The executor's last report of itself; folded into the view the planner plans on.
    report: BotReport,
}

/// The queues and the feedback of the central brain. See the module docs.
#[derive(Debug, Default)]
pub struct Bus {
    bots: Mutex<Bots>,
    /// The intent seq counter (across all bots, monotonic).
    seq: AtomicU64,
}

#[derive(Debug, Default)]
struct Bots {
    map: FxHashMap<u32, BotPlan>,
    /// The bot ids in a stable order (the round-robin of the replans).
    order: Vec<u32>,
    /// Where the next sweep starts its round-robin.
    next_replan: usize,
}

impl Bus {
    pub fn new() -> Bus {
        Bus::default()
    }

    /// The head of the bot's queue, consumed: the executor should start it. `None` when the queue
    /// is empty (the sweep refills within its tick).
    pub fn next_intent(&self, id: u32) -> Option<Intent> {
        let mut bots = self.bots.lock();
        let p = bots.map.get_mut(&id)?;
        let intent = p.plan.get(p.cursor).cloned();
        if intent.is_some() {
            p.cursor += 1;
        }
        intent
    }

    /// The head without consuming it (the executor looks whether it should interrupt).
    pub fn head(&self, id: u32) -> Option<Intent> {
        let bots = self.bots.lock();
        let p = bots.map.get(&id)?;
        p.plan.get(p.cursor).cloned()
    }

    /// The head could not be run (cooling down, gated, pack in hand): hand out the next one. The
    /// skipped intent returns with the next plan of the bot.
    pub fn skip(&self, id: u32) {
        if let Some(p) = self.bots.lock().map.get_mut(&id) {
            p.cursor += 1;
        }
    }

    /// The executor started a goal: a central intent (its `seq`) or one of the local duties and
    /// commands (`seq` 0, the queue is not consumed by it).
    pub fn started(&self, id: u32, seq: u64) {
        if let Some(p) = self.bots.lock().map.get_mut(&id) {
            p.started = seq;
        }
    }

    /// The executor's goal ended: `seq` is the intent it ran (0 for a goal the queue did not
    /// start), `ok` whether it ended without failing. The queue position was already past the
    /// intent when it was handed out; a failure only lowers the kind's standing for the next
    /// plan ([`planner::FAIL_TTL_SECS`]), and repeated failures inside
    /// [`planner::FAIL_WINDOW_SECS`] count as a pattern.
    pub fn ended(&self, id: u32, seq: u64, ok: bool, kind: GoalKind) {
        let mut bots = self.bots.lock();
        let Some(p) = bots.map.get_mut(&id) else {
            return;
        };
        p.started = 0;
        if seq != 0 && !ok {
            let now = u32::try_from(super::unix_ms() / 1000).unwrap_or(u32::MAX);
            let i = kind.index();
            p.failed_at[i] = now;
            if p.fail_window_start[i] == 0
                || now.saturating_sub(p.fail_window_start[i]) > planner::FAIL_WINDOW_SECS
            {
                p.fail_window_start[i] = now;
                p.fail_count[i] = 1;
            } else {
                p.fail_count[i] = p.fail_count[i].saturating_add(1);
            }
        }
    }

    /// The executor noticed its situation changed (a new zone, hurt): replan this bot out of turn
    /// at the next sweep.
    pub fn hint(&self, id: u32) {
        if let Some(p) = self.bots.lock().map.get_mut(&id) {
            p.hint = true;
        }
    }

    /// The executor reported how far its worn set is behind its tier (0..=1). Kept per bot and
    /// folded into the view the planner plans on; a bot the sweep has not seen yet keeps it for
    /// its first plan.
    pub fn observe(&self, id: u32, gear_gap: f32) {
        self.observe_report(id, BotReport::gear_only(gear_gap));
    }

    /// The executor reported what it knows about itself: the gear deficit, quests ready, labor,
    /// danger, and the rest ([`BotReport`]). Kept per bot and folded into the view the planner
    /// plans on at the next sweep.
    pub fn observe_report(&self, id: u32, report: BotReport) {
        let mut bots = self.bots.lock();
        bots.map.entry(id).or_default().report = report;
    }

    /// The gear deficit the executor reported for `id` (0 when it said nothing).
    pub fn gear_gap_of(&self, id: u32) -> f32 {
        self.bots
            .lock()
            .map
            .get(&id)
            .map_or(0.0, |p| p.report.gear_gap)
    }

    /// One sweep: replan the bots whose plan is due, at most `budget` of them, round-robin over
    /// the stable bot order; `shards` splits that order into groups (processed one after the
    /// other here; the split is where per-shard workers would go). Bots the hub no longer lists
    /// are forgotten.
    #[allow(clippy::too_many_arguments)]
    pub fn sweep(
        &self,
        views: &FxHashMap<u32, BotView>,
        now_ms: u64,
        budget: usize,
        k: &Knowledge,
        policy: &planner::Policy,
        shards: usize,
        replan_ms: u64,
    ) {
        let mut bots = self.bots.lock();
        // new bots join the stable order (sorted once: the round-robin must not depend on the
        // map's iteration order). A bot the executor already reported something about (a gear
        // report, say) has a map entry but no place in the order yet; `entry` keeps its data.
        let in_order: std::collections::HashSet<u32> = bots.order.iter().copied().collect();
        let mut fresh: Vec<u32> = views
            .keys()
            .copied()
            .filter(|id| !in_order.contains(id))
            .collect();
        fresh.sort_unstable();
        for id in &fresh {
            bots.map.entry(*id).or_default();
        }
        if !fresh.is_empty() {
            bots.order.extend(fresh);
            bots.order.sort_unstable();
        }
        // forget the bots that went away
        let gone: Vec<u32> = bots
            .map
            .iter()
            .filter(|(id, p)| {
                !views.contains_key(id) && now_ms.saturating_sub(p.planned_at) >= FORGET_AFTER_MS
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            bots.map.remove(&id);
        }
        let (n, due_ids) = {
            let Bots {
                map,
                order,
                next_replan: _,
            } = &mut *bots;
            order.retain(|id| map.contains_key(id));
            // which bots are due (a cheap status pass over all of them), in round-robin order
            let n = order.len();
            let mut due_ids: Vec<u32> = Vec::new();
            for id in order.iter() {
                let Some(p) = map.get_mut(id) else { continue };
                let Some(view) = views.get(id) else { continue };
                let due =
                    p.hint || p.plan.is_empty() || now_ms.saturating_sub(p.planned_at) >= replan_ms;
                if !due {
                    continue;
                }
                p.hint = false;
                p.planned_at = now_ms;
                due_ids.push(*id);
                let _ = view;
            }
            (n, due_ids)
        };
        if n == 0 || due_ids.is_empty() {
            return;
        }
        // the replans, in shards over the round-robin order, at most `budget` all together
        let mut left = budget.max(1);
        for shard_ids in due_ids.chunks(due_ids.len().div_ceil(shards.max(1))) {
            for &id in shard_ids {
                // snapshot the failure standing and the executor's report, then plan without
                // the bot's entry borrowed
                let (states, report) = {
                    let p = bots.map.get(&id).expect("inserted above");
                    let now_s = now_ms / 1000;
                    let mut states = [FailState::None; GoalKind::COUNT];
                    for g in GoalKind::ALL {
                        let i = g.index();
                        let repeated = p.fail_count[i] >= planner::FAIL_REPEAT_COUNT
                            && p.fail_window_start[i] > 0
                            && now_s
                                <= u64::from(p.fail_window_start[i])
                                    + u64::from(planner::FAIL_WINDOW_SECS);
                        if repeated {
                            states[i] = FailState::Repeated;
                        } else if p.failed_at[i] > 0
                            && now_s < u64::from(p.failed_at[i]) + u64::from(planner::FAIL_TTL_SECS)
                        {
                            states[i] = FailState::Recent;
                        }
                    }
                    (states, p.report)
                };
                // the view the sweep collected, with the executor's report folded in
                let mut view = views[&id].clone();
                report.apply(&mut view);
                let mut seq = self.seq.load(Ordering::Relaxed);
                let failed_fn = move |g: GoalKind| states[g.index()];
                let plan = planner::plan(&view, k, policy, &failed_fn, &mut seq);
                let p = bots.map.get_mut(&id).expect("inserted above");
                p.plan = plan;
                p.cursor = 0;
                p.started = 0;
                self.seq.store(seq, Ordering::Relaxed);
                left = left.saturating_sub(1);
                if left == 0 {
                    // remember where this sweep stopped: the first due bot it did not reach
                    bots.next_replan = due_ids.iter().position(|r| *r > id).map_or(0, |pos| {
                        bots.order
                            .iter()
                            .position(|o| o == &due_ids[pos])
                            .unwrap_or(0)
                    });
                    return;
                }
            }
        }
        // every due bot was replanned: start at the top next time
        bots.next_replan = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::central::knowledge::Knowledge;
    use crate::central::planner::{BotView, Policy};

    fn k() -> Knowledge {
        Knowledge {
            zones: std::collections::HashMap::new(),
            min_pack_level: 10,
            max_quest_level: 50,
            ..Knowledge::default()
        }
    }

    fn view(id: u32, level: u8) -> BotView {
        BotView {
            id,
            level,
            ..BotView::default()
        }
    }

    fn views(ids: impl IntoIterator<Item = (u32, u8)>) -> FxHashMap<u32, BotView> {
        ids.into_iter().map(|(id, l)| (id, view(id, l))).collect()
    }

    #[test]
    fn the_queue_flows_head_to_tail_and_refills_with_the_next_plan() {
        let bus = Bus::new();
        let v = views([(1, 20)]);
        bus.sweep(&v, 0, 10, &k(), &Policy::default(), 1, 5_000);
        let first = bus.next_intent(1).unwrap();
        let second = bus.next_intent(1).unwrap();
        assert_ne!(first.kind, second.kind, "the queue hands out in order");
        assert_ne!(first.seq, second.seq);
        // the queue drains in order, then stays empty until the next plan
        let mut last = second;
        while let Some(i) = bus.next_intent(1) {
            assert!(i.seq > last.seq);
            last = i;
        }
        assert!(bus.next_intent(1).is_none());
        assert!(bus.head(1).is_none());
        bus.sweep(&v, 10_000, 10, &k(), &Policy::default(), 1, 5_000);
        assert!(bus.next_intent(1).is_some(), "the replan refills the queue");
    }

    #[test]
    fn a_goal_the_queue_did_not_start_does_not_disturb_it() {
        let bus = Bus::new();
        bus.sweep(&views([(1, 20)]), 0, 10, &k(), &Policy::default(), 1, 5_000);
        let first = bus.next_intent(1).unwrap();
        bus.started(1, first.seq);
        // a duty started its own goal and ended it: the queue position does not move
        bus.ended(1, 0, true, GoalKind::Wander);
        let second = bus.next_intent(1).unwrap();
        assert_ne!(second.kind, first.kind);
        // the queue's own intent ending is only remembered for the next plan
        bus.ended(1, first.seq, false, first.kind);
        let failed_kind = first.kind;
        let mut seq = 0;
        let plan = planner::plan(
            &view(1, 20),
            &k(),
            &Policy::default(),
            &move |g| {
                if g == failed_kind {
                    FailState::Recent
                } else {
                    FailState::None
                }
            },
            &mut seq,
        );
        assert_eq!(plan.last().map(|i| i.kind), Some(first.kind));
    }

    #[test]
    fn two_failures_in_the_window_make_a_kind_repeated() {
        let bus = Bus::new();
        bus.sweep(&views([(1, 20)]), 0, 10, &k(), &Policy::default(), 1, 5_000);
        let first = bus.next_intent(1).unwrap();
        bus.started(1, first.seq);
        bus.ended(1, first.seq, false, first.kind);
        // the second failure, a moment later (same real second as far as the window is
        // concerned), makes the kind a repeated failure
        bus.ended(1, first.seq, false, first.kind);
        bus.sweep(
            &views([(1, 20)]),
            10_000,
            10,
            &k(),
            &Policy::default(),
            1,
            5_000,
        );
        let mut seen = Vec::new();
        while let Some(i) = bus.next_intent(1) {
            seen.push(i);
        }
        assert_eq!(
            seen.last().map(|i| i.kind),
            Some(first.kind),
            "the repeatedly failed kind is the queue's tail"
        );
    }

    #[test]
    fn a_reported_quest_ready_raises_the_quest_in_the_next_plan() {
        let bus = Bus::new();
        bus.sweep(&views([(1, 20)]), 0, 10, &k(), &Policy::default(), 1, 5_000);
        let mut base = Vec::new();
        while let Some(i) = bus.next_intent(1) {
            base.push(i);
        }
        let quest_base = base
            .iter()
            .find(|i| i.kind == GoalKind::Quest)
            .map(|i| i.score)
            .unwrap();
        bus.observe_report(
            1,
            BotReport {
                quests_ready: 2,
                ..Default::default()
            },
        );
        bus.sweep(
            &views([(1, 20)]),
            10_000,
            10,
            &k(),
            &Policy::default(),
            1,
            5_000,
        );
        let mut seen = Vec::new();
        while let Some(i) = bus.next_intent(1) {
            seen.push(i);
        }
        let quest = seen.iter().find(|i| i.kind == GoalKind::Quest).unwrap();
        assert!(
            quest.score > quest_base,
            "quests ready lift the quest's score in the next plan"
        );
    }

    #[test]
    fn the_replan_budget_is_round_robin_over_a_stable_order() {
        let bus = Bus::new();
        let v = views([(1, 20), (2, 20), (3, 20), (4, 20)]);
        bus.sweep(&v, 0, 2, &k(), &Policy::default(), 1, 5_000);
        let with_plan = (1..=4).filter(|id| bus.head(*id).is_some()).count();
        assert_eq!(with_plan, 2, "the budget covers two bots per sweep");
        // the next sweep covers the other two (the round-robin remembers where it stopped)
        bus.sweep(&v, 1, 2, &k(), &Policy::default(), 1, 5_000);
        let with_plan = (1..=4).filter(|id| bus.head(*id).is_some()).count();
        assert_eq!(with_plan, 4);
    }

    #[test]
    fn a_hint_replans_out_of_turn() {
        let bus = Bus::new();
        let v = views([(1, 20), (2, 20)]);
        bus.sweep(&v, 0, 1, &k(), &Policy::default(), 1, 5_000);
        assert!(bus.head(2).is_none(), "the budget covered one bot");
        bus.hint(2);
        bus.sweep(&v, 1, 1, &k(), &Policy::default(), 1, 5_000);
        // the hint makes bot 2 due while bot 1's plan is fresh: the one replan of this sweep is
        // bot 2's
        assert!(bus.head(2).is_some(), "the hinted bot is replanned");
    }

    #[test]
    fn shards_split_the_order_without_changing_the_result() {
        let v = views((1..=8).map(|id| (id, 20)));
        let one = Bus::new();
        one.sweep(&v, 0, 100, &k(), &Policy::default(), 1, 5_000);
        let four = Bus::new();
        four.sweep(&v, 0, 100, &k(), &Policy::default(), 4, 5_000);
        for id in 1..=8 {
            let a = one.head(id).unwrap();
            let b = four.head(id).unwrap();
            assert_eq!(a.kind, b.kind, "bot {id} gets the same plan either way");
        }
    }

    #[test]
    fn bots_that_leave_are_forgotten() {
        let bus = Bus::new();
        bus.sweep(&views([(1, 20)]), 0, 10, &k(), &Policy::default(), 1, 5_000);
        assert!(bus.head(1).is_some());
        // bot 1 is gone from the hub: its queue lives FORGET_AFTER_MS, then goes
        bus.sweep(
            &views([] as [(u32, u8); 0]),
            30_000,
            10,
            &k(),
            &Policy::default(),
            1,
            5_000,
        );
        assert!(bus.head(1).is_some());
        bus.sweep(
            &views([] as [(u32, u8); 0]),
            120_000,
            10,
            &k(),
            &Policy::default(),
            1,
            5_000,
        );
        assert!(bus.head(1).is_none());
    }

    #[test]
    fn an_observed_gear_gap_reaches_the_next_plan() {
        let bus = Bus::new();
        assert_eq!(bus.gear_gap_of(1), 0.0, "nothing said yet");
        // a bot the sweep has never seen keeps its observation for its first plan
        bus.observe(1, 0.9);
        assert_eq!(bus.gear_gap_of(1), 0.9);
        bus.sweep(&views([(1, 20)]), 0, 10, &k(), &Policy::default(), 1, 5_000);
        // the plan the sweep wrote ranks the gear goal as earning work: the executor's report
        // made it to the planner even though the collected view said nothing
        let mut seen = Vec::new();
        while let Some(i) = bus.next_intent(1) {
            seen.push(i);
        }
        let gear = seen.iter().find(|i| i.kind == GoalKind::Gear).unwrap();
        assert_eq!(gear.priority, planner::prio::EARN);
        // clamped into 0..=1
        bus.observe(1, 7.0);
        assert_eq!(bus.gear_gap_of(1), 1.0);
    }

    #[test]
    fn three_hundred_bots_are_planned_well_within_the_tick() {
        let bus = Bus::new();
        let v = views((1..=300).map(|id| (id, 20)));
        let started = std::time::Instant::now();
        bus.sweep(&v, 0, 1_000, &k(), &Policy::default(), 1, 5_000);
        let took = started.elapsed();
        assert!(
            took.as_millis() < 100,
            "a full sweep of 300 bots took {} ms",
            took.as_millis()
        );
        assert_eq!((1..=300).filter(|id| bus.head(*id).is_some()).count(), 300);
    }
}
