// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
//! Serialized Win32 calls. User actions take precedence over background polling.
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::{collections::VecDeque, thread};

#[derive(Clone, Copy)]
pub(super) enum Priority {
    User,
    Query,
    Poll,
}
type Job = Box<dyn FnOnce() + Send>;
#[derive(Default)]
struct Queue {
    jobs: [VecDeque<Job>; 3],
    closed: bool,
}
impl Queue {
    fn take(&mut self) -> Option<Job> {
        self.jobs.iter_mut().find_map(VecDeque::pop_front)
    }
}
#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}
pub(super) struct Worker(Arc<Shared>);
impl Worker {
    pub fn new() -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        thread::Builder::new()
            .name("HWND commands".into())
            .spawn(move || {
                loop {
                    let mut q = worker.queue.lock().unwrap();
                    if q.closed {
                        break;
                    }
                    if let Some(job) = q.take() {
                        drop(q);
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    } else {
                        drop(worker.wake.wait(q).unwrap())
                    }
                }
            })?;
        Ok(Self(shared))
    }
    pub fn submit<T: Send + 'static>(
        &self,
        priority: Priority,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Option<mpsc::Receiver<T>> {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut q = self.0.queue.lock().ok()?;
        let jobs = &mut q.jobs[priority as usize];
        if jobs.len() >= 64 {
            return None;
        }
        jobs.push_back(Box::new(move || {
            let _ = tx.send(f());
        }));
        self.0.wake.notify_one();
        Some(rx)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap().closed = true;
        self.0.wake.notify_one();
    }
}
#[test]
fn user_before_query_before_poll() {
    let mut q = Queue::default();
    let (tx, rx) = mpsc::channel();
    for p in [Priority::Poll, Priority::Query, Priority::User] {
        let tx = tx.clone();
        q.jobs[p as usize].push_back(Box::new(move || tx.send(p as usize).unwrap()))
    }
    while let Some(job) = q.take() {
        job()
    }
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 1, 2]);
    let w = Worker::new().unwrap();
    assert_eq!(w.submit(Priority::Query, || 7).unwrap().recv().unwrap(), 7)
}

#[test]
fn panic_closes_reply_and_worker_continues() {
    let w = Worker::new().unwrap();
    let failed = w
        .submit(Priority::Query, || -> u8 { panic!("fixture") })
        .unwrap();
    let next = w.submit(Priority::User, || 7).unwrap();
    assert!(failed.recv().is_err());
    assert_eq!(
        next.recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        7
    );
}
