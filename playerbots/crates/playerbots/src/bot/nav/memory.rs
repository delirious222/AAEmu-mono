//! What one bot remembers about routes it has walked: where it got stuck, which goals
//! failed, and which trips succeeded. A trip that failed twice is not planned the same
//! way a third time: [`NavState`](super::trip::NavState) seeds its first search with
//! penalties around the remembered stuck spots (an alternate route), and gives a blocked
//! route only one stuck replan instead of two.
//!
//! Records are keyed by the start and goal cells (25 m, like the grind goal's spawn
//! cells) and kept for [`MEMORY_MS`] after the last failure. A success after a failure
//! clears the block: a route that works once is not bad. The list is bounded and
//! evicts the entry with the least evidence when full.

use smallvec::SmallVec;

/// Most routes remembered.
pub const MAX_ROUTES: usize = 16;
/// The size of a start/goal cell (metres).
pub const CELL_M: f32 = 25.0;
/// How long a failure is remembered (matches the `Avoid` windows).
pub const MEMORY_MS: u64 = 600_000;
/// Failures of one route after which it counts as blocked.
pub const BLOCK_FAILURES: u32 = 2;
/// Most stuck spots remembered per route.
const MAX_STUCK_SPOTS: usize = 4;

/// Why a trip failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteFailure {
    /// The stuck detector gave up on the route.
    Stuck,
    /// The trip took longer than its limit.
    Timeout,
    /// The search proved the goal unreachable.
    Unreachable,
    /// A partial route made no progress.
    NoProgress,
}

#[derive(Debug, Clone, PartialEq)]
struct RouteRecord {
    from_cell: (i32, i32),
    to_cell: (i32, i32),
    attempts: u32,
    successes: u32,
    failures: u32,
    /// Fastest successful trip, ms since the trip started.
    best_ms: Option<u64>,
    last_failed_ms: u64,
    last_ok_ms: u64,
    /// Last time anything was recorded for this route.
    last_seen_ms: u64,
    last_reason: Option<RouteFailure>,
    /// Where the bot got stuck on this route, newest first.
    stuck_spots: SmallVec<[(f32, f32); MAX_STUCK_SPOTS]>,
}

impl RouteRecord {
    fn new(from: [f32; 2], goal: [f32; 2]) -> Self {
        RouteRecord {
            from_cell: cell_of(from),
            to_cell: cell_of(goal),
            attempts: 0,
            successes: 0,
            failures: 0,
            best_ms: None,
            last_failed_ms: 0,
            last_ok_ms: 0,
            last_seen_ms: 0,
            last_reason: None,
            stuck_spots: SmallVec::new(),
        }
    }

    /// Whether the record is still worth keeping at `now_ms`.
    fn alive(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.last_failed_ms) < MEMORY_MS
            || self.last_ok_ms > self.last_failed_ms
    }

    /// Failures with no success since, within the memory window.
    fn blocked(&self, now_ms: u64) -> bool {
        self.failures >= BLOCK_FAILURES
            && self.last_failed_ms > self.last_ok_ms
            && now_ms.saturating_sub(self.last_failed_ms) < MEMORY_MS
    }
}

/// The cell a horizontal point falls in.
fn cell_of(p: [f32; 2]) -> (i32, i32) {
    (
        (p[0] / CELL_M).floor() as i32,
        (p[1] / CELL_M).floor() as i32,
    )
}

/// Routes a bot has walked, remembered per start/goal cell pair. See the module docs.
#[derive(Debug, Default)]
pub struct RouteMemory {
    routes: SmallVec<[RouteRecord; MAX_ROUTES]>,
}

impl RouteMemory {
    /// The record for the route `from` → `goal`, if any.
    fn find(&self, from: [f32; 2], goal: [f32; 2]) -> Option<&RouteRecord> {
        let (f, t) = (cell_of(from), cell_of(goal));
        self.routes
            .iter()
            .find(|r| r.from_cell == f && r.to_cell == t)
    }

    /// The record, creating it (and evicting the least-evidenced one when full).
    fn entry(&mut self, from: [f32; 2], goal: [f32; 2]) -> &mut RouteRecord {
        if self.find(from, goal).is_none() {
            if self.routes.len() >= MAX_ROUTES {
                let i = self
                    .routes
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, r)| r.attempts)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.routes.remove(i);
            }
            self.routes.push(RouteRecord::new(from, goal));
        }
        let (f, t) = (cell_of(from), cell_of(goal));
        self.routes
            .iter_mut()
            .find(|r| r.from_cell == f && r.to_cell == t)
            .expect("just inserted")
    }

    /// Drops records whose failures have run out of the memory window.
    pub fn prune(&mut self, now_ms: u64) {
        self.routes.retain(|r| r.alive(now_ms));
    }

    /// A trip failed. `at` is where the bot got stuck, when it did.
    pub fn record_failure(
        &mut self,
        now_ms: u64,
        from: [f32; 2],
        goal: [f32; 2],
        reason: RouteFailure,
        at: Option<[f32; 2]>,
    ) {
        let r = self.entry(from, goal);
        r.attempts += 1;
        r.failures += 1;
        r.last_failed_ms = now_ms;
        r.last_seen_ms = now_ms;
        r.last_reason = Some(reason);
        if let Some(at) = at {
            push_spot(&mut r.stuck_spots, at);
        }
    }

    /// A trip arrived. `elapsed_ms` is how long the trip took.
    pub fn record_success(&mut self, now_ms: u64, from: [f32; 2], goal: [f32; 2], elapsed_ms: u64) {
        let r = self.entry(from, goal);
        r.attempts += 1;
        r.successes += 1;
        r.last_ok_ms = now_ms;
        r.last_seen_ms = now_ms;
        r.best_ms = Some(r.best_ms.map_or(elapsed_ms, |b| b.min(elapsed_ms)));
    }

    /// The bot got stuck on this route (whether the trip recovers or not): remember
    /// where, so the next trip to the same goal does not plan through the same spot.
    pub fn note_stuck(&mut self, now_ms: u64, from: [f32; 2], goal: [f32; 2], at: [f32; 2]) {
        let r = self.entry(from, goal);
        push_spot(&mut r.stuck_spots, at);
        r.last_seen_ms = now_ms;
    }

    /// Whether `from` → `goal` failed [`BLOCK_FAILURES`] times with no success since.
    pub fn blocked(&self, from: [f32; 2], goal: [f32; 2], now_ms: u64) -> bool {
        self.find(from, goal).is_some_and(|r| r.blocked(now_ms))
    }

    /// Failures remembered for `from` → `goal`, 0 once they have run out of the window.
    pub fn failure_count(&self, from: [f32; 2], goal: [f32; 2], now_ms: u64) -> u32 {
        self.find(from, goal)
            .filter(|r| now_ms.saturating_sub(r.last_failed_ms) < MEMORY_MS)
            .map_or(0, |r| r.failures)
    }

    /// Where the bot got stuck on `from` → `goal` before, if still remembered.
    pub fn stuck_spots(&self, from: [f32; 2], goal: [f32; 2], now_ms: u64) -> &[(f32, f32)] {
        match self.find(from, goal) {
            Some(r)
                if !r.stuck_spots.is_empty()
                    && now_ms.saturating_sub(r.last_seen_ms) < MEMORY_MS =>
            {
                &r.stuck_spots
            }
            _ => &[],
        }
    }

    /// The fastest successful trip to `goal` from `from`, ms.
    pub fn best_time_ms(&self, from: [f32; 2], goal: [f32; 2]) -> Option<u64> {
        self.find(from, goal).and_then(|r| r.best_ms)
    }
}

/// Remembers `at` (newest first), dropping a remembered spot within 5 m of it and
/// keeping at most [`MAX_STUCK_SPOTS`].
fn push_spot(spots: &mut SmallVec<[(f32, f32); MAX_STUCK_SPOTS]>, at: [f32; 2]) {
    spots.retain(|s| ((s.0 - at[0]).powi(2) + (s.1 - at[1]).powi(2)).sqrt() > 5.0);
    spots.insert(0, (at[0], at[1]));
    spots.truncate(MAX_STUCK_SPOTS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_failures_block_a_route_until_a_success() {
        let mut m = RouteMemory::default();
        let (from, goal) = ([10.0, 10.0], [190.0, 50.0]);
        m.record_failure(1_000, from, goal, RouteFailure::Stuck, Some([20.0, 50.0]));
        assert!(!m.blocked(from, goal, 2_000), "one failure is bad luck");
        m.record_failure(5_000, from, goal, RouteFailure::Stuck, Some([22.0, 51.0]));
        assert!(m.blocked(from, goal, 6_000), "two are a pattern");
        assert_eq!(m.failure_count(from, goal, 6_000), 2);
        m.record_success(10_000, from, goal, 40_000);
        assert!(!m.blocked(from, goal, 11_000));
        assert_eq!(m.best_time_ms(from, goal), Some(40_000));
        m.record_success(20_000, from, goal, 30_000);
        assert_eq!(m.best_time_ms(from, goal), Some(30_000), "the fastest wins");
    }

    #[test]
    fn failures_run_out_of_the_memory_window() {
        let mut m = RouteMemory::default();
        let (from, goal) = ([0.0, 0.0], [100.0, 0.0]);
        m.record_failure(1_000, from, goal, RouteFailure::Timeout, None);
        m.record_failure(2_000, from, goal, RouteFailure::Timeout, None);
        assert!(m.blocked(from, goal, 3_000));
        assert!(
            !m.blocked(from, goal, 2_000 + MEMORY_MS),
            "old failures do not block forever"
        );
        assert_eq!(m.failure_count(from, goal, 2_000 + MEMORY_MS), 0);
    }

    #[test]
    fn stuck_spots_are_remembered_and_deduplicated() {
        let mut m = RouteMemory::default();
        let (from, goal) = ([0.0, 0.0], [100.0, 0.0]);
        m.note_stuck(0, from, goal, [30.0, 0.0]);
        m.note_stuck(1, from, goal, [31.0, 1.0]);
        m.note_stuck(2, from, goal, [60.0, 0.0]);
        assert_eq!(m.stuck_spots(from, goal, 3), &[(60.0, 0.0), (31.0, 1.0)]);
        assert!(m.stuck_spots(from, [200.0, 0.0], 3).is_empty());
    }

    #[test]
    fn routes_are_bounded_and_the_least_evidenced_goes_first() {
        let mut m = RouteMemory::default();
        for i in 0..(MAX_ROUTES + 4) {
            m.record_failure(
                i as u64,
                [i as f32 * 30.0, 0.0],
                [500.0, 0.0],
                RouteFailure::Stuck,
                None,
            );
        }
        assert_eq!(m.routes.len(), MAX_ROUTES);
        assert_eq!(m.failure_count([0.0, 0.0], [500.0, 0.0], 1_000), 0);
    }
}
