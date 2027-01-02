//! Work that goes on after the call that started it: a script has 30
//! seconds, a film may take an hour.
//!
//! One job runs at a time, in the order they came; a few more may wait. A
//! job is followed and stopped by its id, from a script, the browser or
//! HTTP. Jobs live as long as the process: a headless run waits for them,
//! and whoever stops the process stops them first, so that they clean up
//! ([`Jobs::stop_all`]).

use crate::reply;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Most jobs that wait for the one running.
const MAX_WAITING: usize = 8;
/// Finished jobs whose outcome is kept.
const KEPT: usize = 64;

/// The process's jobs.
pub fn jobs() -> &'static Jobs {
    static JOBS: LazyLock<Jobs> = LazyLock::new(Jobs::default);
    &JOBS
}

/// What a job's work is given.
#[derive(Debug, Clone, Default)]
pub struct Control {
    /// Steps done, for whoever asks.
    pub done: Arc<AtomicU32>,
    /// Set when the work should stop: clean up and return an error.
    pub stop: Arc<AtomicBool>,
}

impl Control {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

type Work = Box<dyn FnOnce(&Control) -> Result<Value, String> + Send>;

#[derive(Clone, Default)]
pub struct Jobs(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Notified whenever a job changes state.
    changed: Condvar,
}

#[derive(Default)]
struct State {
    started: u64,
    jobs: Vec<Job>,
    waiting: VecDeque<(u64, Work)>,
    /// A thread is working through the jobs.
    busy: bool,
    /// The process is about to end ([`Jobs::stop_all`]).
    stopping: bool,
}

struct Job {
    id: u64,
    kind: &'static str,
    total: u32,
    control: Control,
    cancelled: bool,
    at: At,
}

enum At {
    Queued,
    Running(Instant),
    Ended(Duration, Outcome),
}

enum Outcome {
    Done(Value),
    Failed(String),
    Cancelled,
}

impl Job {
    fn ended(&self) -> bool {
        matches!(self.at, At::Ended(..))
    }

    /// What `cad.jobs` shows (`Job` in `web/src/video-api.ts`). A failure is
    /// not called `error`: asking about a failed job is not an error.
    fn to_json(&self) -> Value {
        let (state, seconds) = match &self.at {
            At::Queued => ("queued", 0.0),
            At::Running(since) => ("running", since.elapsed().as_secs_f64()),
            At::Ended(took, outcome) => (
                match outcome {
                    Outcome::Done(_) => "done",
                    Outcome::Failed(_) => "failed",
                    Outcome::Cancelled => "cancelled",
                },
                took.as_secs_f64(),
            ),
        };
        let done = self.control.done.load(Ordering::Relaxed).min(self.total);
        let r1 = |v: f64| (v * 10.0).round() / 10.0;
        let remaining = (state == "running" && done > 0)
            .then(|| r1(seconds * (self.total - done) as f64 / done as f64));
        let (result, failure) = match &self.at {
            At::Ended(_, Outcome::Done(v)) => (Some(v), None),
            At::Ended(_, Outcome::Failed(e)) => (None, Some(e)),
            _ => (None, None),
        };
        json!({
            "ok": true,
            "job": name(self.id),
            "kind": self.kind,
            "state": state,
            "done": done,
            "total": self.total,
            "seconds": r1(seconds),
            "remaining": remaining,
            "failure": failure,
            "result": result,
        })
    }
}

fn name(id: u64) -> String {
    format!("job_{id}")
}

impl Jobs {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start `work`, or queue it behind the jobs before it. `total`: the
    /// steps it counts in [`Control::done`]. Returns the job as JSON.
    pub fn start(
        &self,
        kind: &'static str,
        total: u32,
        work: impl FnOnce(&Control) -> Result<Value, String> + Send + 'static,
    ) -> Result<Value, String> {
        let mut s = self.state();
        if s.stopping {
            return Err("the program is being stopped".into());
        }
        if s.waiting.len() >= MAX_WAITING {
            return Err(format!(
                "{MAX_WAITING} jobs are waiting already; cancel one or try again later"
            ));
        }
        s.started += 1;
        let id = s.started;
        s.jobs.push(Job {
            id,
            kind,
            total,
            control: Control::default(),
            cancelled: false,
            at: At::Queued,
        });
        s.waiting.push_back((id, Box::new(work)));
        let over = s
            .jobs
            .iter()
            .filter(|j| j.ended())
            .count()
            .saturating_sub(KEPT);
        for _ in 0..over {
            let oldest = s.jobs.iter().position(Job::ended).expect("counted");
            s.jobs.remove(oldest);
        }
        if !s.busy {
            let jobs = self.clone();
            std::thread::Builder::new()
                .name("jobs".into())
                .spawn(move || jobs.work())
                .map_err(|e| format!("start a job: {e}"))?;
            s.busy = true;
        }
        Ok(s.job(id).expect("just added").to_json())
    }

    /// Run waiting jobs until there are none.
    fn work(&self) {
        loop {
            let mut s = self.state();
            let Some((id, work)) = s.waiting.pop_front() else {
                s.busy = false;
                self.0.changed.notify_all();
                return;
            };
            let job = s.job(id).expect("a waiting job is listed");
            let since = Instant::now();
            job.at = At::Running(since);
            let control = job.control.clone();
            drop(s);
            self.0.changed.notify_all();

            let result = std::panic::catch_unwind(AssertUnwindSafe(|| work(&control)))
                .unwrap_or_else(|panic| Err(reply::panic_message(panic)));

            let mut s = self.state();
            let job = s.job(id).expect("a running job is listed");
            let outcome = match result {
                Ok(v) => Outcome::Done(v),
                Err(_) if job.cancelled => Outcome::Cancelled,
                Err(e) => Outcome::Failed(e),
            };
            match &outcome {
                Outcome::Done(_) => tracing::info!("{} is done", name(id)),
                Outcome::Failed(e) => tracing::error!("{} failed: {e}", name(id)),
                Outcome::Cancelled => tracing::info!("{} was cancelled", name(id)),
            }
            job.at = At::Ended(since.elapsed(), outcome);
            drop(s);
            self.0.changed.notify_all();
        }
    }

    /// Answer the calls `jobs`, `job {job}` and `cancelJob {job}`.
    pub fn call(&self, method: &str, args: &Value) -> Result<Value, String> {
        if method == "jobs" {
            let jobs: Vec<Value> = self.state().jobs.iter().map(Job::to_json).collect();
            return Ok(json!({ "jobs": jobs }));
        }
        let given = args["job"]
            .as_str()
            .ok_or("which job? give the id cad.renderVideo returned")?;
        let id = given
            .strip_prefix("job_")
            .and_then(|n| n.parse().ok())
            .filter(|id| self.state().job(*id).is_some())
            .ok_or_else(|| format!("no job '{given}'"))?;
        if method == "cancelJob" {
            self.cancel(id);
        }
        Ok(self
            .state()
            .job(id)
            .ok_or_else(|| format!("no job '{given}'"))?
            .to_json())
    }

    /// A waiting job ends at once, a running one as soon as it notices, an
    /// ended one stays as it is.
    fn cancel(&self, id: u64) {
        let mut s = self.state();
        let waited = s.waiting.iter().position(|w| w.0 == id);
        // Dropped after the lock: the work may hold a lot.
        let _work = waited.and_then(|i| s.waiting.remove(i));
        if let Some(job) = s.job(id).filter(|j| !j.ended()) {
            job.cancelled = true;
            job.control.stop.store(true, Ordering::Relaxed);
            if waited.is_some() {
                job.at = At::Ended(Duration::ZERO, Outcome::Cancelled);
            }
        }
        drop(s);
        self.0.changed.notify_all();
    }

    /// Cancel every job, take no new ones, and wait until all have cleaned
    /// up, but not longer than `patience`.
    pub fn stop_all(&self, patience: Duration) {
        let ids: Vec<u64> = {
            let mut s = self.state();
            s.stopping = true;
            s.jobs.iter().map(|j| j.id).collect()
        };
        for id in ids {
            self.cancel(id);
        }
        let _ = self
            .0
            .changed
            .wait_timeout_while(self.state(), patience, |s| s.busy);
    }

    pub fn stopping(&self) -> bool {
        self.state().stopping
    }

    /// Wait until no job is left to run, telling `progress` about the
    /// running one every now and then and at every change. Returns the jobs
    /// as they ended.
    pub fn wait_all(&self, mut progress: impl FnMut(&Value)) -> Vec<Value> {
        let mut s = self.state();
        while s.busy {
            if let Some(job) = s.jobs.iter().find(|j| matches!(j.at, At::Running(_))) {
                let job = job.to_json();
                drop(s);
                progress(&job);
                s = self.state();
                if !s.busy {
                    break;
                }
            }
            s = self
                .0
                .changed
                .wait_timeout(s, Duration::from_secs(2))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        s.jobs.iter().map(Job::to_json).collect()
    }
}

impl State {
    fn job(&mut self, id: u64) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| j.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn state(jobs: &Jobs, job: &Value) -> Value {
        jobs.call("job", job).unwrap()
    }

    /// A job that runs until it is told to go on (or stopped).
    fn held(jobs: &Jobs) -> (Value, mpsc::Sender<()>) {
        let (go, wait) = mpsc::channel::<()>();
        let job = jobs
            .start("test", 10, move |c| {
                c.done.store(5, Ordering::Relaxed);
                loop {
                    match wait.recv_timeout(Duration::from_millis(5)) {
                        Ok(()) => return Ok(json!({ "made": 1 })),
                        Err(_) if c.stopped() => return Err("stopped".into()),
                        Err(_) => {}
                    }
                }
            })
            .unwrap();
        (job, go)
    }

    fn until(jobs: &Jobs, job: &Value, want: &str) -> Value {
        for _ in 0..1000 {
            let now = state(jobs, job);
            if now["state"] == want {
                return now;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never {want}: {}", state(jobs, job));
    }

    #[test]
    fn one_at_a_time_in_order() {
        let jobs = Jobs::default();
        let (a, go_a) = held(&jobs);
        let (b, go_b) = held(&jobs);
        assert_eq!((&a["job"], &b["job"]), (&json!("job_1"), &json!("job_2")));
        let now = until(&jobs, &a, "running");
        assert_eq!((&now["done"], &now["total"]), (&json!(5), &json!(10)));
        assert_eq!(state(&jobs, &b)["state"], "queued");
        go_a.send(()).unwrap();
        let now = until(&jobs, &a, "done");
        assert_eq!(now["result"]["made"], 1);
        until(&jobs, &b, "running");
        go_b.send(()).unwrap();
        let all = jobs.wait_all(|_| {});
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|j| j["state"] == "done"), "{all:?}");
        // The thread is gone, and a new job gets a new one.
        let (c, go_c) = held(&jobs);
        go_c.send(()).unwrap();
        until(&jobs, &c, "done");
    }

    #[test]
    fn cancelling() {
        let jobs = Jobs::default();
        let (a, _go_a) = held(&jobs);
        let (b, _go_b) = held(&jobs);
        until(&jobs, &a, "running");
        // A waiting job never runs.
        assert_eq!(jobs.call("cancelJob", &b).unwrap()["state"], "cancelled");
        jobs.call("cancelJob", &a).unwrap();
        let ended = until(&jobs, &a, "cancelled");
        assert_eq!(ended["failure"], Value::Null);
        // Again, and a job that never was.
        assert_eq!(jobs.call("cancelJob", &a).unwrap()["state"], "cancelled");
        assert!(jobs.call("cancelJob", &json!({"job": "job_9"})).is_err());
        assert!(jobs.call("job", &json!({})).is_err());
    }

    #[test]
    fn failures_and_panics() {
        let jobs = Jobs::default();
        jobs.start("test", 1, |_| Err("no disk".into())).unwrap();
        jobs.start("test", 1, |_| panic!("broken")).unwrap();
        let all = jobs.wait_all(|_| {});
        assert_eq!(all[0]["failure"], "no disk");
        assert_eq!(all[1]["state"], "failed");
        assert!(all[1]["failure"].as_str().unwrap().contains("broken"));
    }

    #[test]
    fn a_full_queue_says_so_and_stopping_empties_it() {
        let jobs = Jobs::default();
        let (a, _go) = held(&jobs);
        until(&jobs, &a, "running");
        for _ in 0..MAX_WAITING {
            jobs.start("test", 1, |_| Ok(Value::Null)).unwrap();
        }
        let e = jobs.start("test", 1, |_| Ok(Value::Null)).unwrap_err();
        assert!(e.contains("waiting already"), "{e}");
        jobs.stop_all(Duration::from_secs(10));
        let list = jobs.call("jobs", &Value::Null).unwrap();
        let list = list["jobs"].as_array().unwrap();
        assert_eq!(list.len(), MAX_WAITING + 1);
        assert!(list.iter().all(|j| j["state"] == "cancelled"), "{list:?}");
        assert!(jobs.start("test", 1, |_| Ok(Value::Null)).is_err());
    }
}
