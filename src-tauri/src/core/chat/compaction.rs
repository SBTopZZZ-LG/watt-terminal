//! Background context compaction for one chat: a small state machine per conversation, separate from the turn's cancel
//! token and from the history lock.
//!
//! A job summarises a prefix of the stored history in the background while the turn keeps going. When its summary is
//! ready it is applied at the boundary the job was started with (`History::replace_prefix`), so the rest of the history
//! (including messages written while the job ran) stays intact. A step that would exceed the context budget waits on
//! the job instead of pruning when it can; a failed job ends the turn once, with the failure event as the message.
//!
//! Lock order: `turn_cancel` -> compaction -> (drop compaction before taking history) -> history. Never take the
//! `turn_cancel` slot while holding the compaction mutex.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::core::chat::trim;
use crate::core::llm::TurnCancel;

/// The fraction of the context budget at which automatic compaction starts.
const THRESHOLD_PERCENT: i64 = 80;
/// How long `wait` sleeps between checks of the turn's cancel token.
const WAIT_POLL: Duration = Duration::from_millis(50);

/// A completed summary waiting to be applied at `boundary`.
#[derive(Debug)]
pub struct Pending {
    pub job: u64,
    pub boundary: usize,
    pub summary: String,
}

pub enum CompactionState {
    Idle,
    Running { job: u64, boundary: usize, cancel: Arc<TurnCancel> },
    Ready(Pending),
    Failed { message: String },
}

/// The coarse phase of the state machine, for code that only needs to know whether a job is active or settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Running,
    Ready,
    Failed,
}

/// What `list_chats` reports about a chat's compaction: None when idle, "running" while a job is active or its summary
/// is waiting to be applied, and "failed" with the message after a failure.
#[derive(Debug, Clone, Serialize)]
pub struct CompactionInfo {
    pub phase: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// What `wait` observed. `Ready` leaves the summary in place for the caller to apply (so a step can re-fit); `Failed`
/// leaves the message in place too, since the job's finisher emits the user-facing failure event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    Ready,
    Failed,
    Cancelled,
    Idle,
}

/// One chat's compaction state. Every method takes the compaction mutex and releases it before returning.
pub struct Compaction {
    state: Mutex<CompactionState>,
    cv: Condvar,
    next_job: AtomicU64,
}

impl Default for Compaction {
    fn default() -> Self {
        Self::new()
    }
}

impl Compaction {
    pub fn new() -> Self {
        Compaction {
            state: Mutex::new(CompactionState::Idle),
            cv: Condvar::new(),
            next_job: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, CompactionState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn allocate(&self) -> u64 {
        self.next_job.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Idle -> Running. Returns the job id and its own cancel token, which the job's side call uses (never the turn's).
    pub fn begin(&self, boundary: usize) -> Option<(u64, Arc<TurnCancel>)> {
        let mut state = self.lock();
        if !matches!(&*state, CompactionState::Idle) {
            return None;
        }
        let job = self.allocate();
        let cancel = Arc::new(TurnCancel::new());
        *state = CompactionState::Running { job, boundary, cancel: cancel.clone() };
        Some((job, cancel))
    }

    /// Idle or Failed -> Running, clearing a previous failure. Refuses while a job is running or a summary is ready.
    pub fn begin_retry(&self, boundary: usize) -> Result<(u64, Arc<TurnCancel>), String> {
        let mut state = self.lock();
        if !matches!(&*state, CompactionState::Idle | CompactionState::Failed { .. }) {
            return Err("A compaction is already running".into());
        }
        let job = self.allocate();
        let cancel = Arc::new(TurnCancel::new());
        *state = CompactionState::Running { job, boundary, cancel: cancel.clone() };
        self.cv.notify_all();
        Ok((job, cancel))
    }

    /// Running(same job) -> Ready. Stale job finishes are discarded silently.
    pub fn finish_ok(&self, job: u64, summary: String) -> bool {
        let mut state = self.lock();
        let CompactionState::Running { job: current, boundary, .. } = &*state else { return false };
        if *current != job {
            return false;
        }
        *state = CompactionState::Ready(Pending { job, boundary: *boundary, summary });
        self.cv.notify_all();
        true
    }

    /// Running(same job) -> Failed. Stale job finishes are discarded silently.
    pub fn finish_err(&self, job: u64, message: String) -> bool {
        let mut state = self.lock();
        let CompactionState::Running { job: current, .. } = &*state else { return false };
        if *current != job {
            return false;
        }
        *state = CompactionState::Failed { message };
        self.cv.notify_all();
        true
    }

    /// Ready -> Idle, returning the pending summary for application at its boundary.
    pub fn take_ready(&self) -> Option<Pending> {
        let mut state = self.lock();
        if !matches!(&*state, CompactionState::Ready(_)) {
            return None;
        }
        let taken = std::mem::replace(&mut *state, CompactionState::Idle);
        self.cv.notify_all();
        match taken {
            CompactionState::Ready(pending) => Some(pending),
            _ => unreachable!(),
        }
    }

    /// Blocks while Running, re-checking `turn_cancel` at `WAIT_POLL`. Returns as soon as the job settles, without
    /// holding the compaction mutex.
    pub fn wait(&self, turn_cancel: &TurnCancel) -> Waited {
        let mut state = self.lock();
        loop {
            match &*state {
                CompactionState::Running { .. } => {
                    if turn_cancel.is_cancelled() {
                        return Waited::Cancelled;
                    }
                    let (next, _) = self.cv.wait_timeout(state, WAIT_POLL).unwrap_or_else(|e| e.into_inner());
                    state = next;
                }
                CompactionState::Ready(_) => return Waited::Ready,
                CompactionState::Failed { .. } => return Waited::Failed,
                CompactionState::Idle => return Waited::Idle,
            }
        }
    }

    /// Any state -> Idle, cancelling a running job's token and waking every waiter. Used when a chat closes or the
    /// conversation is reset, restored or adopted, so a stale job can never apply to different content.
    pub fn abort(&self) {
        let mut state = self.lock();
        if let CompactionState::Running { cancel, .. } = &*state {
            cancel.cancel();
        }
        *state = CompactionState::Idle;
        self.cv.notify_all();
    }

    pub fn phase(&self) -> Phase {
        match &*self.lock() {
            CompactionState::Idle => Phase::Idle,
            CompactionState::Running { .. } => Phase::Running,
            CompactionState::Ready(_) => Phase::Ready,
            CompactionState::Failed { .. } => Phase::Failed,
        }
    }

    /// The chat-list view of this state (`None` when idle).
    pub fn info(&self) -> Option<CompactionInfo> {
        match &*self.lock() {
            CompactionState::Idle => None,
            CompactionState::Running { .. } | CompactionState::Ready(_) => {
                Some(CompactionInfo { phase: "running", message: None })
            }
            CompactionState::Failed { message } => {
                Some(CompactionInfo { phase: "failed", message: Some(message.clone()) })
            }
        }
    }
}

/// True when `used` prompt tokens reach `THRESHOLD_PERCENT` of the request's context budget. No known limit, or a
/// budget that leaves no room for a request, never triggers compaction.
pub fn over_threshold(used: u32, limit: Option<u32>, reserve: u32) -> bool {
    let Some(limit) = limit else { return false };
    let budget = trim::budget(limit, reserve);
    budget > 0 && i64::from(used) >= budget * THRESHOLD_PERCENT / 100
}

/// Whether `snapshot` has enough of a conversation to summarise: at least one user message, one assistant message,
/// and two messages in total.
pub fn eligible(snapshot: &[Value]) -> bool {
    snapshot.len() >= 2
        && snapshot.iter().any(|m| m["role"] == "user")
        && snapshot.iter().any(|m| m["role"] == "assistant")
}

/// Starts one compaction job: `job` and `cancel` are from `Compaction::begin` / `begin_retry`, and `snapshot` is the
/// stored history up to the boundary. The spawner is supplied by the caller (lib.rs in the app, tests in the harness)
/// and is responsible for calling `finish_ok` / `finish_err` and emitting the outcome event once the job settles.
pub type Spawner = Arc<dyn Fn(u64, Arc<TurnCancel>, Vec<Value>) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn over_threshold_uses_eighty_percent_of_the_trim_budget() {
        // budget(2000, 200) = 1600; 80% = 1280.
        assert!(!over_threshold(1279, Some(2000), 200));
        assert!(over_threshold(1280, Some(2000), 200));
        assert!(over_threshold(2000, Some(2000), 200));
        assert!(!over_threshold(10_000, None, 200));
        assert!(!over_threshold(10_000, Some(200), 200), "no budget left");
        assert!(!over_threshold(10_000, Some(100), 200), "negative budget");
    }

    #[test]
    fn eligible_needs_a_user_and_an_assistant_message() {
        let user = json!({"role": "user", "content": "hi"});
        let assistant = json!({"role": "assistant", "content": "hello"});
        assert!(!eligible(&[]));
        assert!(!eligible(std::slice::from_ref(&user)));
        assert!(!eligible(&[user.clone(), user.clone()]));
        assert!(!eligible(&[assistant.clone(), assistant.clone()]));
        assert!(eligible(&[user, assistant]));
    }

    #[test]
    fn a_job_goes_running_ready_idle_and_applies_at_its_boundary() {
        let c = Compaction::new();
        assert_eq!(c.phase(), Phase::Idle);
        assert!(c.info().is_none());
        let (job, cancel) = c.begin(2).unwrap();
        assert_eq!(c.phase(), Phase::Running);
        assert_eq!(c.info().unwrap().phase, "running");
        assert!(!cancel.is_cancelled());
        assert!(c.begin(3).is_none(), "only one job at a time");
        assert!(!c.finish_err(job + 1, "stale".into()), "a stale job id cannot settle");
        assert_eq!(c.phase(), Phase::Running);
        assert!(c.finish_ok(job, "summary".into()));
        assert_eq!(c.phase(), Phase::Ready);
        assert_eq!(c.info().unwrap().phase, "running");
        assert!(!c.finish_ok(job, "again".into()));
        let pending = c.take_ready().unwrap();
        assert_eq!((pending.job, pending.boundary, pending.summary.as_str()), (job, 2, "summary"));
        assert_eq!(c.phase(), Phase::Idle);
        assert!(c.take_ready().is_none());
    }

    #[test]
    fn wait_sees_ready_failed_and_cancelled() {
        let c = Compaction::new();
        let turn = TurnCancel::new();
        assert_eq!(c.wait(&turn), Waited::Idle);

        let (job, _) = c.begin(1).unwrap();
        assert!(c.finish_ok(job, "s".into()));
        assert_eq!(c.wait(&turn), Waited::Ready);
        assert_eq!(c.phase(), Phase::Ready, "wait leaves the summary to be applied");
        assert!(c.take_ready().is_some());

        let (job, _) = c.begin_retry(1).unwrap();
        assert!(c.finish_err(job, "failed".into()));
        assert_eq!(c.info().unwrap().message.as_deref(), Some("failed"));
        assert_eq!(c.wait(&turn), Waited::Failed);

        let (_job, job_cancel) = c.begin_retry(1).unwrap();
        turn.cancel();
        assert_eq!(c.wait(&turn), Waited::Cancelled);
        assert!(!job_cancel.is_cancelled(), "the job has its own token");
        c.abort();
        assert!(job_cancel.is_cancelled(), "abort cancels the job token");
        assert_eq!(c.phase(), Phase::Idle);
    }

    #[test]
    fn retry_clears_failed_but_refuses_a_running_or_ready_job() {
        let c = Compaction::new();
        let (job, _) = c.begin(2).unwrap();
        assert_eq!(c.begin_retry(2).err().unwrap(), "A compaction is already running");
        assert!(c.finish_ok(job, "s".into()));
        assert_eq!(c.begin_retry(2).err().unwrap(), "A compaction is already running");
        assert!(c.take_ready().is_some());
        let (job, _) = c.begin(2).unwrap();
        assert!(c.finish_err(job, "boom".into()));
        assert_eq!(c.info().unwrap().phase, "failed");
        let (retry, _) = c.begin_retry(2).unwrap();
        assert_ne!(retry, job);
        assert_eq!(c.phase(), Phase::Running);
        assert!(c.info().unwrap().message.is_none());
    }

    #[test]
    fn abort_clears_every_state_and_wakes_waiters() {
        for prepare in [
            Box::new(|_c: &Compaction| {}) as Box<dyn Fn(&Compaction)>,
            Box::new(|c: &Compaction| { let (job, _) = c.begin(1).unwrap(); assert!(c.finish_ok(job, "s".into())); }),
            Box::new(|c: &Compaction| { let (job, _) = c.begin(1).unwrap(); assert!(c.finish_err(job, "e".into())); }),
            Box::new(|c: &Compaction| { let _ = c.begin(1).unwrap(); }),
        ] {
            let c = Compaction::new();
            prepare(&c);
            c.abort();
            assert_eq!(c.phase(), Phase::Idle);
            assert!(c.info().is_none());
        }
    }
}
