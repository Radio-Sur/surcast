//! Turns events into stored deliveries and sends them. Every webhook has at
//! most one request under way, so its events arrive in order, and a target
//! that is slow or gone holds up nobody else.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, Notify};
use tokio::task::{Id, JoinSet};
use uuid::Uuid;

use super::repository::{self, Head};
use super::sender::{Outcome, Problem, Sender};
use crate::errors::AppError;
use crate::events::{Event, EventBus};

/// Requests under way at the same time.
const MAX_REQUESTS: usize = 64;
/// How soon a change made in the panel is noticed, and the pause after a
/// failed query.
const POLL: Duration = Duration::from_secs(5);
const CLEANUP: Duration = Duration::from_secs(3600);

/// Seconds between the attempts, so five of them take about an hour.
const PAUSES: [i64; 4] = [30, 2 * 60, 10 * 60, 45 * 60];
/// Deliveries that waited behind others get fewer attempts. Otherwise a dead
/// target would collect more events than it ever gets rid of.
const GIVE_UP_AFTER: TimeDelta = TimeDelta::minutes(75);
/// What was playing or how many listened is only interesting while it is true.
const OUTDATED_AFTER: TimeDelta = TimeDelta::minutes(5);

pub struct Worker {
    db: PgPool,
    sender: &'static Sender,
    pub(super) wake: Notify,
}

impl Worker {
    pub fn new(db: PgPool, sender: &'static Sender) -> Arc<Self> {
        Arc::new(Self {
            db,
            sender,
            wake: Notify::new(),
        })
    }

    /// Runs for the lifetime of the process. Events published after this call
    /// are not missed.
    pub fn start(self: Arc<Self>, events: &EventBus) {
        let (_, events) = events.subscribe();
        tokio::spawn(self.clone().collect(events));
        tokio::spawn(clean_up(self.db.clone()));
        tokio::spawn(self.dispatch());
    }

    async fn collect(self: Arc<Self>, mut events: broadcast::Receiver<Arc<Event>>) {
        loop {
            match events.recv().await {
                // Failures are logged where they happen.
                Ok(event) => {
                    if matches!(repository::enqueue(&self.db, &event).await, Ok(1..)) {
                        self.wake.notify_one();
                    }
                }
                Err(RecvError::Lagged(missed)) => tracing::warn!(missed, "webhooks could not keep up and missed events"),
                Err(RecvError::Closed) => return,
            }
        }
    }

    async fn dispatch(self: Arc<Self>) {
        let mut requests = JoinSet::new();
        let mut busy: HashMap<Id, Uuid> = HashMap::new();
        loop {
            let mut pause = POLL;
            if busy.len() < MAX_REQUESTS {
                let under_way: Vec<Uuid> = busy.values().copied().collect();
                let now = Utc::now();
                for head in repository::heads(&self.db, &under_way).await.unwrap_or_default() {
                    if head.next_attempt_at > now {
                        pause = pause.min((head.next_attempt_at - now).to_std().unwrap_or_default());
                        break;
                    }
                    if busy.len() == MAX_REQUESTS {
                        break;
                    }
                    let webhook = head.webhook_id;
                    let request = requests.spawn(self.clone().run(head));
                    busy.insert(request.id(), webhook);
                }
            }
            tokio::select! {
                () = self.wake.notified() => {}
                Some(done) = requests.join_next_with_id() => {
                    let id = match done {
                        Ok((id, ())) => id,
                        Err(error) => error.id(),
                    };
                    busy.remove(&id);
                }
                () = tokio::time::sleep(pause) => {}
            }
        }
    }

    async fn run(self: Arc<Self>, head: Head) {
        if self.deliver(&head).await.is_err() {
            // Already logged. The delivery is still due, and would be tried
            // again at once.
            tokio::time::sleep(POLL).await;
        }
    }

    async fn deliver(&self, head: &Head) -> Result<(), AppError> {
        // Both can be deleted at any time.
        let Some(webhook) = repository::find_target(&self.db, head.webhook_id).await? else {
            return Ok(());
        };
        let Some(job) = repository::find_job(&self.db, head.id).await? else {
            return Ok(());
        };
        let now = Utc::now();
        let refused = match () {
            () if !webhook.enabled => Some(Problem::Disabled),
            () if is_outdated(&job.event_type, job.created_at, now) => Some(Problem::Outdated),
            () => None,
        };
        if let Some(problem) = refused {
            return repository::finish(&self.db, head.id, webhook.id, None, Some(problem.as_str())).await;
        }

        let attempt = job.attempts + 1;
        repository::begin_attempt(&self.db, head.id, now + pause_after(attempt).unwrap_or(GIVE_UP_AFTER)).await?;
        let outcome = self.sender.send(&webhook, head.id, &job.payload).await;
        let status = outcome.status.map(i32::from);
        match next_attempt(&outcome, attempt, &job.event_type, job.created_at, Utc::now()) {
            Some(at) => repository::postpone(&self.db, head.id, at, status, outcome.error()).await,
            None => {
                if let Some(error) = outcome.error() {
                    tracing::warn!(webhook = %webhook.id, event = job.event_type, attempt, status, error, "webhook delivery failed");
                }
                repository::finish(&self.db, head.id, webhook.id, status, outcome.error()).await
            }
        }
    }
}

/// Finished deliveries of webhooks that get no new ones.
async fn clean_up(db: PgPool) {
    let mut interval = tokio::time::interval(CLEANUP);
    loop {
        interval.tick().await;
        // Logged there, and tried again next time.
        let _ = repository::delete_expired(&db).await;
    }
}

fn is_outdated(event_type: &str, created_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    matches!(event_type, "song.changed" | "listeners.changed") && now - created_at > OUTDATED_AFTER
}

/// `None` after the last attempt.
fn pause_after(attempt: i32) -> Option<TimeDelta> {
    let index = usize::try_from(attempt - 1).ok()?;
    PAUSES.get(index).map(|seconds| TimeDelta::seconds(*seconds))
}

/// When to try again. `None`: the delivery is over, successful or not.
fn next_attempt(outcome: &Outcome, attempt: i32, event_type: &str, created_at: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !outcome.is_temporary() {
        return None;
    }
    let pause = pause_after(attempt)?;
    // At least a second, whatever the target says.
    let pause = outcome.retry_after.map_or(pause, |asked| asked.max(TimeDelta::seconds(1)));
    let at = now.checked_add_signed(pause)?;
    (at - created_at <= GIVE_UP_AFTER && !is_outdated(event_type, created_at, at)).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(status: u16, retry_after: Option<i64>) -> Outcome {
        Outcome {
            status: Some(status),
            problem: Some(Problem::Status),
            retry_after: retry_after.map(TimeDelta::seconds),
        }
    }

    /// Seconds after the event at which a target is tried.
    fn attempts(outcome: &Outcome, event_type: &str, waited: i64) -> Vec<i64> {
        let created_at = Utc::now();
        let mut now = created_at + TimeDelta::seconds(waited);
        let mut attempts = vec![waited];
        while let Some(at) = next_attempt(outcome, attempts.len() as i32, event_type, created_at, now) {
            attempts.push((at - created_at).num_seconds());
            now = at;
        }
        attempts
    }

    #[test]
    fn temporary_failures_are_repeated_for_an_hour() {
        for outcome in [
            Outcome::failed(Problem::Timeout),
            Outcome::failed(Problem::Connection),
            answered(408, None),
            answered(429, None),
            answered(503, None),
        ] {
            assert_eq!(attempts(&outcome, "station.stopped", 0), [0, 30, 150, 750, 3450], "{outcome:?}");
        }
    }

    #[test]
    fn permanent_failures_are_final() {
        for outcome in [
            Outcome::default(),
            Outcome::failed(Problem::AddressRefused),
            Outcome::failed(Problem::Redirect),
            Outcome::failed(Problem::Template),
            answered(400, None),
            answered(404, Some(5)),
        ] {
            assert_eq!(attempts(&outcome, "station.stopped", 0), [0], "{outcome:?}");
        }
    }

    #[test]
    fn a_title_is_not_repeated_once_it_is_old() {
        let gone = Outcome::failed(Problem::Connection);
        assert_eq!(attempts(&gone, "song.changed", 0), [0, 30, 150]);
        assert_eq!(attempts(&gone, "listeners.changed", 200), [200, 230]);
    }

    #[test]
    fn what_waited_long_behind_others_is_tried_once() {
        assert_eq!(attempts(&Outcome::failed(Problem::Timeout), "live.ended", 4500), [4500]);
    }

    #[test]
    fn the_target_chooses_the_pause() {
        assert_eq!(attempts(&answered(429, Some(2)), "station.stopped", 0), [0, 2, 4, 6, 8]);
        assert_eq!(attempts(&answered(503, Some(0)), "station.stopped", 0), [0, 1, 2, 3, 4]);
        assert_eq!(attempts(&answered(429, Some(1000)), "song.changed", 0), [0]);
        assert_eq!(attempts(&answered(429, Some(i64::from(u32::MAX))), "station.stopped", 0), [0]);
    }
}
