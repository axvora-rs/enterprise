//! Bounded, typed delivery retries for [`NotificationRouter`].
//!
//! Retrying is opt-in. [`NotificationRouter::dispatch`] keeps its historical
//! single-attempt behavior, while
//! [`NotificationRouter::dispatch_with_retry`] re-attempts a channel only
//! when the failure is classified as retryable by
//! [`NotificationError::is_retryable`]. A channel is retried before the next
//! channel is attempted, and once a channel exhausts its attempts (or fails
//! permanently) the error is returned immediately, so later channels are not
//! attempted. Channels already delivered stay delivered, matching
//! [`NotificationRouter::dispatch`].

use std::time::Duration;

use crate::{
    Channel, DeliveryReceipt, Notification, NotificationError, NotificationRouter,
    RecipientPreferences, Rendered, Transport,
};

/// Bounded retry schedule for a single channel delivery.
///
/// The policy bounds the total number of delivery attempts (including the
/// first attempt) and the delay between attempts. After a failed attempt the
/// next delay starts at `initial_delay` and grows by `multiplier` after each
/// further failure, capped at `max_delay`. A multiplier of 1 therefore gives
/// a fixed delay of `initial_delay` (still capped by `max_delay`).
///
/// A policy is only a schedule. It does not decide whether a failure may be
/// retried; that decision is made per error by
/// [`NotificationError::is_retryable`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeliveryRetryPolicy {
    max_attempts: u32,
    initial_delay: Duration,
    max_delay: Duration,
    multiplier: u32,
}

impl DeliveryRetryPolicy {
    /// Creates a validated policy.
    ///
    /// Returns [`NotificationError::InvalidRetryPolicy`] when
    /// `max_attempts` is outside `1..=10`, `multiplier` is zero,
    /// either delay is zero, or `max_delay` is shorter than
    /// `initial_delay`.
    pub fn new(
        max_attempts: u32,
        initial_delay: Duration,
        max_delay: Duration,
        multiplier: u32,
    ) -> Result<Self, NotificationError> {
        if !(1..=10).contains(&max_attempts) {
            return Err(NotificationError::InvalidRetryPolicy(
                "max_attempts must be between 1 and 10".to_owned(),
            ));
        }
        if multiplier == 0 {
            return Err(NotificationError::InvalidRetryPolicy(
                "multiplier must be at least 1".to_owned(),
            ));
        }
        if initial_delay.is_zero() {
            return Err(NotificationError::InvalidRetryPolicy(
                "initial_delay must be greater than zero".to_owned(),
            ));
        }
        if max_delay.is_zero() {
            return Err(NotificationError::InvalidRetryPolicy(
                "max_delay must be greater than zero".to_owned(),
            ));
        }
        if max_delay < initial_delay {
            return Err(NotificationError::InvalidRetryPolicy(
                "max_delay must not be shorter than initial_delay".to_owned(),
            ));
        }
        Ok(Self {
            max_attempts,
            initial_delay,
            max_delay,
            multiplier,
        })
    }

    /// Maximum number of delivery attempts, including the first attempt.
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// Delay before the first retry.
    pub fn initial_delay(&self) -> Duration {
        self.initial_delay
    }

    /// Upper bound for any single delay between attempts.
    pub fn max_delay(&self) -> Duration {
        self.max_delay
    }

    /// Factor by which the delay grows after each further failure.
    pub fn multiplier(&self) -> u32 {
        self.multiplier
    }

    /// Delay before the retry that follows `failed_attempt`.
    ///
    /// `failed_attempt` is one-based: the first failure waits
    /// `initial_delay`, the second waits `initial_delay * multiplier`, and
    /// so on, capped at `max_delay`.
    pub(crate) fn delay_before_retry(&self, failed_attempt: u32) -> Duration {
        let mut delay = self.initial_delay.min(self.max_delay);
        for _ in 1..failed_attempt {
            delay = delay.checked_mul(self.multiplier).unwrap_or(self.max_delay);
            if delay >= self.max_delay {
                return self.max_delay;
            }
        }
        delay.min(self.max_delay)
    }
}

impl Default for DeliveryRetryPolicy {
    /// Three attempts, starting at 100 ms and doubling up to a 2 s cap.
    fn default() -> Self {
        Self {
            max_attempts: 3,
            initial_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(2),
            multiplier: 2,
        }
    }
}

impl<T: Transport> NotificationRouter<T> {
    /// Renders and delivers a notification, retrying each channel on
    /// retryable delivery failures according to `policy`.
    ///
    /// Selection, rendering, and preference ordering match
    /// [`NotificationRouter::dispatch`]. Only delivery failures classified
    /// retryable by [`NotificationError::is_retryable`] are retried, and
    /// only for the channel that failed. Rendering failures, permanent
    /// delivery failures, and a channel that exhausts its attempts return
    /// the error immediately; remaining channels are not attempted and the
    /// last error for the failed channel is returned. Pass
    /// [`DeliveryRetryPolicy::default`] for the standard schedule, or build
    /// a custom policy with [`DeliveryRetryPolicy::new`].
    pub async fn dispatch_with_retry(
        &self,
        notification: &Notification,
        preferences: &RecipientPreferences,
        policy: &DeliveryRetryPolicy,
    ) -> Result<Vec<DeliveryReceipt>, NotificationError> {
        self.dispatch_inner(notification, preferences, Some(policy))
            .await
    }

    pub(crate) async fn deliver_with_retry(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
        policy: Option<&DeliveryRetryPolicy>,
    ) -> Result<(), NotificationError> {
        let max_attempts = policy.map_or(1, DeliveryRetryPolicy::max_attempts);
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            match self
                .transport
                .deliver(channel, recipient, rendered, tenant)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if attempt >= max_attempts || !error.is_retryable() {
                        return Err(error);
                    }
                    // `attempt < max_attempts` here implies a policy was
                    // supplied, because a missing policy caps attempts at 1.
                    if let Some(policy) = policy {
                        tokio::time::sleep(policy.delay_before_retry(attempt)).await;
                    }
                }
            }
        }
    }
}
