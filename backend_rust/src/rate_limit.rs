//! The rate budget, as arithmetic rather than as middleware.
//!
//! Anonymous OpenFIGI is 25 requests/minute at 10 jobs, shared by every caller in this
//! process: the resolve endpoint, staging's pre-pass and `apply`'s re-ask, and the create and
//! venue-edit resolves. Nothing in `src/` limited anything before this — the OIDC spec
//! promised a per-user bucket on `lookup` and it was never built — so this is the first, and
//! it is written as a seam rather than inline in a handler so every caller can use it.
//!
//! Two callers are outside it. `GET /api/assets/lookup` — and the MCP `lookup_asset` tool,
//! which shares its resolver call — is **unmetered for now**, not by design: the per-user
//! bucket on it is [issue #35](https://github.com/javierarrieta/portfolio-prism/issues/35),
//! still open. It draws, in steady state, on the ~5 requests/minute the process ceiling of
//! 20 leaves under the provider's 25. And `--reresolve-identity` is outside it for a reason
//! that cannot change: a separate process, so an in-process bucket could not bind it. It
//! runs one request at a time and stops at the first provider 429 (the resolver does not
//! keep asking a throttle). A deployment with more than one replica multiplies the process
//! bucket by the replica count.
//!
//! In-process and per-replica. One replica makes the numbers true; two double them. That is
//! recorded in the spec's §10, not hidden here.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A token bucket. `per_minute` refills continuously; `burst` is the ceiling it may hold.
pub struct TokenBucket {
    per_minute: f64,
    burst: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(per_minute: u32, burst: u32) -> Self {
        Self {
            per_minute: per_minute as f64,
            burst: burst as f64,
            tokens: burst as f64,
            last: Instant::now(),
        }
    }

    /// Spend `cost` tokens, or answer how long to wait.
    ///
    /// A cost larger than the burst is refused outright rather than partially spent: the
    /// caller asked for something this bucket can never grant, and a refusal that says so is
    /// better than one that drains the bucket and still fails.
    pub fn try_acquire(&mut self, cost: u32, now: Instant) -> Result<(), Duration> {
        let cost = cost as f64;
        if cost > self.burst {
            return Err(Duration::from_secs(
                ((60.0 * cost) / self.per_minute.max(1.0)).ceil() as u64,
            ));
        }
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + (elapsed * self.per_minute / 60.0)).min(self.burst);
        self.last = now;
        if self.tokens >= cost {
            self.tokens -= cost;
            Ok(())
        } else {
            let missing = cost - self.tokens;
            Err(Duration::from_secs_f64((60.0 * missing) / self.per_minute.max(1.0)))
        }
    }
}

/// Per-user buckets in front of a process-wide one. Both must grant.
pub struct RequestBudget {
    per_user: Mutex<HashMap<i64, TokenBucket>>,
    per_user_rate: u32,
    per_user_burst: u32,
    process: Mutex<TokenBucket>,
}

impl RequestBudget {
    /// `process_per_minute` is what every budgeted caller together may spend — the resolve
    /// endpoint, staging, `apply`'s re-ask, and create/venue-edit — not the provider's 25:
    /// the ~5 requests/min it leaves under that 25 is the headroom the unmetered `lookup`
    /// path uses (D4). Staging is inside this bucket, not in that headroom.
    pub fn new(per_user_rate: u32, per_user_burst: u32, process_per_minute: u32) -> Self {
        Self {
            per_user: Mutex::new(HashMap::new()),
            per_user_rate,
            per_user_burst,
            process: Mutex::new(TokenBucket::new(process_per_minute, process_per_minute)),
        }
    }

    pub fn try_spend(&self, user_id: i64, cost: u32) -> Result<(), Duration> {
        let now = Instant::now();
        let mut users = self.per_user.lock().expect("the budget lock is not poisoned");
        let entry = users
            .entry(user_id)
            .or_insert_with(|| TokenBucket::new(self.per_user_rate, self.per_user_burst));
        entry.try_acquire(cost, now)?;
        let mut process = self.process.lock().expect("the budget lock is not poisoned");
        process.try_acquire(cost, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_bucket_allows_a_burst_then_refills_at_the_stated_rate() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10, 10);
        for _ in 0..10 {
            assert!(b.try_acquire(1, t0).is_ok(), "the burst is ten");
        }
        let refused = b.try_acquire(1, t0).expect_err("the eleventh is refused");
        assert!(refused <= Duration::from_secs(60), "and says when to come back");
        // Ten per minute is one every six seconds.
        assert!(b.try_acquire(1, t0 + Duration::from_secs(6)).is_ok());
    }

    #[test]
    fn a_cost_larger_than_the_burst_is_refused_rather_than_waited_for() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10, 10);
        // A 100-item preview is ten provider requests. Three at a time is what the route asks
        // for, so the cost must be honoured as a cost, not as a loop of single acquires.
        assert!(b.try_acquire(10, t0).is_ok());
        assert!(b.try_acquire(1, t0).is_err());
        assert!(
            TokenBucket::new(10, 2).try_acquire(3, t0).is_err(),
            "a cost the bucket can never hold is a refusal, not a hang"
        );
    }

    #[test]
    fn the_budget_is_per_user_and_per_process() {
        // The process bucket is deliberately smaller than the per-user burst here, so the
        // process ceiling is the one that trips.
        let budget = RequestBudget::new(10, 10, 3);
        assert!(budget.try_spend(1, 1).is_ok());
        assert!(budget.try_spend(2, 1).is_ok(), "another user has their own");
        assert!(budget.try_spend(3, 1).is_ok());
        let refused = budget.try_spend(4, 1).expect_err("the process ceiling is three");
        assert!(refused > Duration::ZERO);
    }
}
