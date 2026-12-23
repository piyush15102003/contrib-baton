//! The API-budget guard (LLD §7.3, S-03, S-16).
//!
//! GitHub charges a GraphQL query by the limits it *requests*, and tells us what is left in
//! the `rateLimit` block of every response. Before each page we compare the points
//! remaining with what the last page cost, so a run stops cleanly instead of crashing into
//! a rate limit halfway through.

use chrono::{DateTime, Utc};

use super::GithubError;

/// Assumed cost of the first page, before we have measured one (LLD: "30 before the first page").
const FIRST_PAGE_ESTIMATE: u32 = 30;

#[derive(Debug, Default)]
pub struct Budget {
    remaining: Option<u32>,
    resets_at: Option<DateTime<Utc>>,
    last_cost: u32,
    total_cost: u32,
}

impl Budget {
    pub fn new() -> Budget {
        Budget::default()
    }

    /// May we send another page? `Err(BudgetExhausted)` only when we *know* we can't afford it.
    pub fn allow(&self) -> Result<(), GithubError> {
        let estimate = if self.last_cost == 0 {
            FIRST_PAGE_ESTIMATE
        } else {
            self.last_cost
        };
        match self.remaining {
            Some(remaining) if remaining < estimate => Err(GithubError::BudgetExhausted {
                remaining,
                resets_at: self.resets_at,
            }),
            _ => Ok(()),
        }
    }

    /// Record what a response said about the budget.
    pub fn record(&mut self, cost: u32, remaining: u32, resets_at: DateTime<Utc>) {
        self.last_cost = cost;
        self.total_cost = self.total_cost.saturating_add(cost);
        self.remaining = Some(remaining);
        self.resets_at = Some(resets_at);
    }

    /// Points spent by this run so far (stored in `runs.graphql_cost`).
    pub fn total_cost(&self) -> u32 {
        self.total_cost
    }

    pub fn remaining(&self) -> Option<u32> {
        self.remaining
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn reset() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap()
    }

    #[test]
    fn an_unmeasured_budget_always_allows_the_first_page() {
        assert!(Budget::new().allow().is_ok());
    }

    #[test]
    fn plenty_remaining_allows_the_next_page() {
        let mut b = Budget::new();
        b.record(28, 4900, reset());
        assert!(b.allow().is_ok());
    }

    #[test]
    fn fewer_points_than_the_last_page_cost_is_refused_with_the_reset_time() {
        let mut b = Budget::new();
        b.record(28, 27, reset());
        match b.allow() {
            Err(GithubError::BudgetExhausted {
                remaining,
                resets_at,
            }) => {
                assert_eq!(remaining, 27);
                assert_eq!(resets_at, Some(reset()));
            }
            other => panic!("expected BudgetExhausted, got {other:?}"),
        }
    }

    #[test]
    fn exactly_enough_points_is_allowed() {
        let mut b = Budget::new();
        b.record(28, 28, reset());
        assert!(b.allow().is_ok());
    }

    #[test]
    fn total_cost_adds_up_across_responses() {
        let mut b = Budget::new();
        b.record(28, 4972, reset());
        b.record(1, 4971, reset());
        assert_eq!(b.total_cost(), 29);
        assert_eq!(b.remaining(), Some(4971));
    }
}
