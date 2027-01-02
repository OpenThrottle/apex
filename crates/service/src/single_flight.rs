//! One run of some work at a time, whose result everybody who asks meanwhile gets.

use std::future::Future;
use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;

/// The run in progress or the last one that ended. The work is a task of its own: it goes on when
/// whoever asked for it goes away.
#[derive(Debug)]
pub(crate) struct SingleFlight<T>(Mutex<Option<watch::Receiver<Option<T>>>>);

impl<T> Default for SingleFlight<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone + Send + Sync + 'static> SingleFlight<T> {
    /// Start `work`, or join the run in progress. `None` when the run ended without a result (it
    /// panicked).
    pub(crate) fn run<W, F>(&self, work: W) -> impl Future<Output = Option<T>> + use<T, W, F>
    where
        W: FnOnce() -> F,
        F: Future<Output = T> + Send + 'static,
    {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut result = match slot.as_ref().filter(|last| in_progress(last)) {
            Some(running) => running.clone(),
            None => {
                let (done, result) = watch::channel(None);
                let work = work();
                tokio::spawn(async move {
                    done.send_replace(Some(work.await));
                });
                slot.insert(result).clone()
            }
        };
        drop(slot);
        async move {
            let ended = result.wait_for(Option::is_some).await.ok()?;
            ended.clone()
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.as_ref().is_some_and(in_progress)
    }

    /// The result of the last run, once it has ended.
    pub(crate) fn last(&self) -> Option<T> {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.as_ref().and_then(|last| last.borrow().clone())
    }
}

/// No result yet, and the task that owes one is still there.
fn in_progress<T>(run: &watch::Receiver<Option<T>>) -> bool {
    run.borrow().is_none() && run.has_changed().is_ok()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::Semaphore;

    use super::*;

    #[tokio::test]
    async fn calls_made_while_it_runs_share_one_run() {
        let flight = SingleFlight::<usize>::default();
        let (runs, gate) = (Arc::new(AtomicUsize::new(0)), Arc::new(Semaphore::new(0)));
        let work = || {
            let (runs, gate) = (Arc::clone(&runs), Arc::clone(&gate));
            async move {
                let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
                gate.acquire().await.expect("open").forget();
                run
            }
        };
        let (first, second) = (flight.run(work), flight.run(work));
        // Whoever asked first stops waiting: the run goes on.
        drop(first);
        assert!(flight.is_running() && flight.last().is_none());
        let third = flight.run(work);
        gate.add_permits(1);
        assert_eq!((second.await, third.await), (Some(1), Some(1)));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(!flight.is_running());
        assert_eq!(flight.last(), Some(1));

        gate.add_permits(1);
        assert_eq!(flight.run(work).await, Some(2), "a later call runs again");
    }

    #[tokio::test]
    async fn a_run_that_panicked_is_over() {
        let flight = SingleFlight::<usize>::default();
        assert_eq!(flight.run(|| async { panic!("made to fail") }).await, None);
        assert!(!flight.is_running() && flight.last().is_none());
        assert_eq!(flight.run(|| async { 3 }).await, Some(3));
    }
}
