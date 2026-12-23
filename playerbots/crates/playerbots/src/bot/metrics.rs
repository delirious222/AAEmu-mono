//! Bot-level performance metrics and the A/B comparison behind them.
//!
//! The brain records every goal start, goal end (success or failure), death episode and
//! level-up into [`BotMetrics`]. From those counters the rates a fleet owner actually cares
//! about follow: deaths per hour, quests per hour, goal switches per hour and the goal success
//! rate. The same counters are mirrored into the journal at every goal end, so a restart does
//! not lose the lifetime record (see `Journal::metrics`).
//!
//! [`compare`] is the A/B harness: run two cohorts (for example the local scoring and the
//! central planner) and compare their rates. A verdict is only given once both sides have
//! enough elapsed time for the rates to mean something.

use serde::{Deserialize, Serialize};

/// Elapsed time both sides of an A/B comparison must have before a verdict is given (15 min).
pub const MIN_AB_HOURS: f64 = 0.25;

/// Cumulative performance counters of one bot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BotMetrics {
    /// Bot clock of the first recorded goal start (0 = nothing recorded yet).
    pub started_ms: u64,
    /// Death episodes.
    pub deaths: u32,
    /// Quest goals that ended successfully.
    pub quests_done: u32,
    /// Goals started.
    pub goal_starts: u32,
    /// Goals ended (success and failure).
    pub goal_ends: u32,
    /// Goals that ended in a failure.
    pub goal_failures: u32,
    /// Starts that replaced a running goal.
    pub switches: u32,
    /// Level-ups observed.
    pub level_ups: u32,
    /// Whether the central mode was on at the last recorded event.
    pub central: bool,
}

impl BotMetrics {
    /// Records a goal start at `now_ms`. `switched` is whether a goal was running.
    pub fn record_start(&mut self, now_ms: u64, switched: bool, central: bool) {
        if self.started_ms == 0 {
            self.started_ms = now_ms;
        }
        self.goal_starts = self.goal_starts.saturating_add(1);
        if switched {
            self.switches = self.switches.saturating_add(1);
        }
        self.central = central;
    }

    /// Records a goal end. `success` is a clean end; `is_quest` counts quest completions.
    pub fn record_end(&mut self, _now_ms: u64, success: bool, is_quest: bool) {
        self.goal_ends = self.goal_ends.saturating_add(1);
        if !success {
            self.goal_failures = self.goal_failures.saturating_add(1);
        }
        if success && is_quest {
            self.quests_done = self.quests_done.saturating_add(1);
        }
    }

    /// Records one death episode.
    pub fn record_death(&mut self) {
        self.deaths = self.deaths.saturating_add(1);
    }

    /// Records `n` level-ups.
    pub fn record_level_ups(&mut self, n: u32) {
        self.level_ups = self.level_ups.saturating_add(n);
    }

    /// Hours since the first recorded event, 0 before anything was recorded.
    pub fn elapsed_hours(&self, now_ms: u64) -> f64 {
        if self.started_ms == 0 || now_ms <= self.started_ms {
            return 0.0;
        }
        (now_ms - self.started_ms) as f64 / 3_600_000.0
    }

    /// Deaths per hour, 0 before any elapsed time.
    pub fn deaths_per_hour(&self, now_ms: u64) -> f64 {
        let h = self.elapsed_hours(now_ms);
        if h <= 0.0 {
            0.0
        } else {
            self.deaths as f64 / h
        }
    }

    /// Quests completed per hour.
    pub fn quests_per_hour(&self, now_ms: u64) -> f64 {
        let h = self.elapsed_hours(now_ms);
        if h <= 0.0 {
            0.0
        } else {
            self.quests_done as f64 / h
        }
    }

    /// Goal switches per hour.
    pub fn switches_per_hour(&self, now_ms: u64) -> f64 {
        let h = self.elapsed_hours(now_ms);
        if h <= 0.0 {
            0.0
        } else {
            self.switches as f64 / h
        }
    }

    /// Share of ended goals that succeeded, `None` before any goal ended.
    pub fn goal_success_rate(&self) -> Option<f64> {
        (self.goal_ends > 0).then(|| 1.0 - self.goal_failures as f64 / self.goal_ends as f64)
    }

    /// A one-line summary for the log.
    pub fn report(&self, now_ms: u64) -> String {
        format!(
            "deaths/h {:.2} quests/h {:.2} switches/h {:.2} success {} goals {}/{} starts {} level-ups {} central {}",
            self.deaths_per_hour(now_ms),
            self.quests_per_hour(now_ms),
            self.switches_per_hour(now_ms),
            self.goal_success_rate()
                .map_or_else(|| "-".to_owned(), |r| format!("{:.0}%", r * 100.0)),
            self.goal_ends - self.goal_failures,
            self.goal_ends,
            self.goal_starts,
            self.level_ups,
            self.central,
        )
    }
}


/// The outcome of an A/B comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The candidate is better on at least one rate and worse on none.
    Better,
    /// The candidate is worse on at least one rate and better on none.
    Worse,
    /// The candidate is better on some rates and worse on others.
    Mixed,
    /// Not enough elapsed time on one side to judge.
    Inconclusive,
}

impl Verdict {
    /// The word for the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Better => "better",
            Verdict::Worse => "worse",
            Verdict::Mixed => "mixed",
            Verdict::Inconclusive => "inconclusive",
        }
    }
}

/// A comparison of `candidate` against `baseline`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Comparison {
    /// Candidate deaths/hour minus baseline deaths/hour (negative is better).
    pub deaths_delta: f64,
    /// Candidate quests/hour minus baseline quests/hour (positive is better).
    pub quests_delta: f64,
    /// Candidate success rate minus baseline success rate (positive is better).
    pub success_delta: f64,
    /// The verdict.
    pub verdict: Verdict,
}

/// Compares `candidate` against `baseline` at `now_ms`. Fewer deaths, more quests and a
/// higher goal success rate are better; a verdict needs [`MIN_AB_HOURS`] on both sides.
pub fn compare(baseline: &BotMetrics, candidate: &BotMetrics, now_ms: u64) -> Comparison {
    let deaths_delta = candidate.deaths_per_hour(now_ms) - baseline.deaths_per_hour(now_ms);
    let quests_delta = candidate.quests_per_hour(now_ms) - baseline.quests_per_hour(now_ms);
    let success_delta = candidate.goal_success_rate().unwrap_or(0.0)
        - baseline.goal_success_rate().unwrap_or(0.0);
    let verdict = if baseline.elapsed_hours(now_ms) < MIN_AB_HOURS
        || candidate.elapsed_hours(now_ms) < MIN_AB_HOURS
    {
        Verdict::Inconclusive
    } else {
        let better = deaths_delta < 0.0 || quests_delta > 0.0 || success_delta > 0.0;
        let worse = deaths_delta > 0.0 || quests_delta < 0.0 || success_delta < 0.0;
        match (better, worse) {
            (true, false) => Verdict::Better,
            (false, true) => Verdict::Worse,
            _ => Verdict::Mixed,
        }
    };
    Comparison {
        deaths_delta,
        quests_delta,
        success_delta,
        verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(started: u64, deaths: u32, quests: u32, ends: u32, failures: u32) -> BotMetrics {
        BotMetrics {
            started_ms: started,
            deaths,
            quests_done: quests,
            goal_ends: ends,
            goal_failures: failures,
            ..BotMetrics::default()
        }
    }

    #[test]
    fn rates_come_from_elapsed_hours() {
        let m = metrics(1_000, 2, 4, 10, 2);
        assert_eq!(m.deaths_per_hour(1_000 + 3_600_000), 2.0);
        assert_eq!(m.quests_per_hour(1_000 + 3_600_000), 4.0);
        assert_eq!(m.goal_success_rate(), Some(0.8));
        assert_eq!(m.deaths_per_hour(0), 0.0);
        assert_eq!(BotMetrics::default().goal_success_rate(), None);
    }

    #[test]
    fn recorders_accumulate() {
        let mut m = BotMetrics::default();
        m.record_start(1_000, false, true);
        m.record_start(2_000, true, true);
        m.record_end(3_000, true, true);
        m.record_end(4_000, false, false);
        m.record_death();
        m.record_level_ups(2);
        assert_eq!((m.goal_starts, m.switches), (2, 1));
        assert_eq!((m.goal_ends, m.goal_failures, m.quests_done), (2, 1, 1));
        assert_eq!((m.deaths, m.level_ups), (1, 2));
        assert_eq!(m.started_ms, 1_000);
    }

    #[test]
    fn compare_needs_minimum_time() {
        let a = metrics(1_000, 0, 10, 10, 0);
        let b = metrics(1_000, 1, 5, 10, 5);
        assert_eq!(
            compare(&a, &b, 1_000 + 800_000).verdict,
            Verdict::Inconclusive
        );
    }

    #[test]
    fn compare_verdicts() {
        let base = metrics(1_000, 4, 4, 10, 2);
        let better = metrics(1_000, 2, 8, 10, 1);
        let worse = metrics(1_000, 6, 2, 10, 4);
        let mixed = metrics(1_000, 2, 2, 10, 2);
        let same = metrics(1_000, 4, 4, 10, 2);
        let now = 1_000 + 3_600_000;
        assert_eq!(compare(&base, &better, now).verdict, Verdict::Better);
        assert_eq!(compare(&base, &worse, now).verdict, Verdict::Worse);
        assert_eq!(compare(&base, &mixed, now).verdict, Verdict::Mixed);
        assert_eq!(compare(&base, &same, now).verdict, Verdict::Mixed);
    }
}
