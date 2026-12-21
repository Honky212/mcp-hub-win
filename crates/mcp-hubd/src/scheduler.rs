use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mcp_hub_core::{RefreshSchedule, ServerRefreshStatus};

use crate::state::AppState;

pub async fn run(state: Arc<AppState>) {
    let mut refresh_tick = tokio::time::interval(Duration::from_millis(250));
    refresh_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut maintenance_tick = tokio::time::interval(Duration::from_secs(60));
    maintenance_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = refresh_tick.tick() => {
                let _ = state.refresh_due_servers().await;
            }
            _ = maintenance_tick.tick() => {
                let _ = state.run_maintenance();
            }
        }
    }
}

pub fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

pub fn next_attempt_ms(schedule: &RefreshSchedule, status: Option<&ServerRefreshStatus>) -> i64 {
    let Some(status) = status else {
        return 0;
    };
    let Some(last_attempt_ms) = status.last_attempt_ms else {
        return 0;
    };
    let delay_ms = if status.consecutive_failures == 0 {
        schedule.interval_ms
    } else {
        retry_delay_ms(
            schedule.retry_initial_ms,
            schedule.retry_max_ms,
            status.consecutive_failures,
        )
    };
    last_attempt_ms.saturating_add(i64::try_from(delay_ms).unwrap_or(i64::MAX))
}

fn retry_delay_ms(initial_ms: u64, max_ms: u64, failures: u64) -> u64 {
    let exponent = failures.saturating_sub(1).min(u32::MAX as u64) as u32;
    initial_ms
        .checked_mul(1_u64.checked_shl(exponent).unwrap_or(u64::MAX))
        .unwrap_or(max_ms)
        .min(max_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(last_attempt_ms: i64, consecutive_failures: u64) -> ServerRefreshStatus {
        ServerRefreshStatus {
            server_id: "docs".into(),
            refreshed_at: String::new(),
            stale: consecutive_failures > 0,
            last_error: None,
            last_attempt_ms: Some(last_attempt_ms),
            consecutive_failures,
        }
    }

    #[test]
    fn never_refreshed_server_is_due_immediately() {
        assert_eq!(next_attempt_ms(&RefreshSchedule::default(), None), 0);
    }

    #[test]
    fn successful_refresh_uses_the_regular_interval() {
        let schedule = RefreshSchedule::default();
        assert_eq!(
            next_attempt_ms(&schedule, Some(&status(10_000, 0))),
            10_000 + schedule.interval_ms as i64
        );
    }

    #[test]
    fn retry_delay_grows_exponentially_and_is_capped() {
        let schedule = RefreshSchedule {
            enabled: true,
            interval_ms: 100_000,
            retry_initial_ms: 1_000,
            retry_max_ms: 5_000,
        };
        let delays = (1..=5)
            .map(|failures| next_attempt_ms(&schedule, Some(&status(0, failures))))
            .collect::<Vec<_>>();
        assert_eq!(delays, [1_000, 2_000, 4_000, 5_000, 5_000]);
    }
}
