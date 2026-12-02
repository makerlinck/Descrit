//! 每个提供方的并发上限：同一 `Limiter::key` 的请求共用一个先进先出的信号量。
//!
//! - 许可按到达的顺序发放；排队时每 25 ms 检查一次取消标记，取消的请求离开队列，不占许可；
//! - 请求中的 `version` 新于登记的版本、且 `permits` 与登记的不同（修改了提供方的并发数）时，从这个请求
//!   起改用新的信号量；持有旧信号量许可的在途请求不受影响，结束时把许可还给旧的信号量。`version` 不比
//!   登记的新时沿用登记的信号量：开始得早的任务带着较早的配置快照，不会把许可数改回去；
//! - `permits` 为 0 时按 1 处理。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use descrit_app::{Limiter, RemoteError};

use crate::transport::CANCEL_POLL;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 信号量表（LLM 与区域客户端共用一张）。
#[derive(Default)]
pub(crate) struct Limiters {
    /// key → (登记的配置版本, 信号量)
    map: Mutex<HashMap<String, (i64, Arc<Fifo>)>>,
}

impl Limiters {
    pub(crate) fn acquire(
        &self,
        limiter: &Limiter,
        cancel: &AtomicBool,
    ) -> Result<Permit, RemoteError> {
        self.semaphore(limiter).acquire(cancel)
    }

    fn semaphore(&self, limiter: &Limiter) -> Arc<Fifo> {
        let permits = limiter.permits.max(1);
        let mut map = lock(&self.map);
        if let Some((version, s)) = map.get_mut(&limiter.key) {
            if limiter.version <= *version {
                return s.clone();
            }
            *version = limiter.version;
            if s.permits == permits {
                return s.clone();
            }
            *s = Arc::new(Fifo::new(permits));
            return s.clone();
        }
        let s = Arc::new(Fifo::new(permits));
        map.insert(limiter.key.clone(), (limiter.version, s.clone()));
        s
    }
}

/// 先进先出的计数信号量。
pub(crate) struct Fifo {
    permits: u32,
    state: Mutex<State>,
    cond: Condvar,
}

struct State {
    available: u32,
    /// 排队者的票号，按到达顺序
    queue: VecDeque<u64>,
    next_ticket: u64,
}

/// 一个许可：drop 时归还。
pub(crate) struct Permit {
    sem: Arc<Fifo>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        lock(&self.sem.state).available += 1;
        self.sem.cond.notify_all();
    }
}

impl Fifo {
    pub(crate) fn new(permits: u32) -> Self {
        Self {
            permits,
            state: Mutex::new(State {
                available: permits,
                queue: VecDeque::new(),
                next_ticket: 0,
            }),
            cond: Condvar::new(),
        }
    }

    pub(crate) fn acquire(self: &Arc<Self>, cancel: &AtomicBool) -> Result<Permit, RemoteError> {
        let mut st = lock(&self.state);
        if st.queue.is_empty() && st.available > 0 {
            st.available -= 1;
            return Ok(Permit { sem: self.clone() });
        }
        let ticket = st.next_ticket;
        st.next_ticket += 1;
        st.queue.push_back(ticket);
        loop {
            if cancel.load(Ordering::SeqCst) {
                st.queue.retain(|t| *t != ticket);
                drop(st);
                // 排在后面的可能因此到了队首
                self.cond.notify_all();
                return Err(RemoteError::Cancelled);
            }
            if st.queue.front() == Some(&ticket) && st.available > 0 {
                st.queue.pop_front();
                st.available -= 1;
                let more = st.available > 0 && !st.queue.is_empty();
                drop(st);
                if more {
                    self.cond.notify_all();
                }
                return Ok(Permit { sem: self.clone() });
            }
            st = self
                .cond
                .wait_timeout(st, CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// 排队的请求数。
    #[cfg(test)]
    fn queued(&self) -> usize {
        lock(&self.state).queue.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    fn wait_until(mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn permits_are_granted_in_arrival_order() {
        let sem = Arc::new(Fifo::new(1));
        let never = AtomicBool::new(false);
        let first = sem.acquire(&never).unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();
        for i in 0..6 {
            let s = sem.clone();
            let order = order.clone();
            handles.push(thread::spawn(move || {
                let never = AtomicBool::new(false);
                let _p = s.acquire(&never).unwrap();
                lock(&order).push(i);
                thread::sleep(Duration::from_millis(5));
            }));
            // 下一个线程在这个线程排进队列之后才开始
            wait_until(|| sem.queued() == i + 1);
        }
        drop(first);
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(*lock(&order), vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn concurrency_never_exceeds_the_permits() {
        let sem = Arc::new(Fifo::new(3));
        let running = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let handles: Vec<_> = (0..12)
            .map(|_| {
                let (sem, running, peak) = (sem.clone(), running.clone(), peak.clone());
                thread::spawn(move || {
                    let never = AtomicBool::new(false);
                    let _p = sem.acquire(&never).unwrap();
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(10));
                    running.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn cancelling_a_queued_request_frees_its_place() {
        let sem = Arc::new(Fifo::new(1));
        let never = AtomicBool::new(false);
        let held = sem.acquire(&never).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (sem, cancel) = (sem.clone(), cancel.clone());
            thread::spawn(move || {
                let started = Instant::now();
                let r = sem.acquire(&cancel).map(|_| ());
                (r, started.elapsed())
            })
        };
        wait_until(|| sem.queued() == 1);
        let behind = {
            let sem = sem.clone();
            thread::spawn(move || {
                let never = AtomicBool::new(false);
                sem.acquire(&never).map(|_| ())
            })
        };
        wait_until(|| sem.queued() == 2);
        let cancelled_at = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        let (r, _) = waiter.join().unwrap();
        assert_eq!(r, Err(RemoteError::Cancelled));
        assert!(cancelled_at.elapsed() < Duration::from_secs(1));
        assert_eq!(sem.queued(), 1);
        drop(held);
        assert_eq!(behind.join().unwrap(), Ok(()));
        assert_eq!(sem.queued(), 0);
    }

    #[test]
    fn changing_the_permits_uses_a_new_semaphore_from_the_next_request() {
        let limiters = Limiters::default();
        let never = AtomicBool::new(false);
        let one = Limiter {
            key: "llm:a".into(),
            permits: 1,
            version: 1,
        };
        let held = limiters.acquire(&one, &never).unwrap();
        let old = limiters.semaphore(&one);
        // 许可数改为 2：新的信号量，在途的请求不占它的许可
        let two = Limiter {
            key: "llm:a".into(),
            permits: 2,
            version: 2,
        };
        let a = limiters.acquire(&two, &never).unwrap();
        let b = limiters.acquire(&two, &never).unwrap();
        let new = limiters.semaphore(&two);
        assert!(!Arc::ptr_eq(&old, &new));
        assert_eq!(lock(&new.state).available, 0);
        drop(held);
        assert_eq!(lock(&old.state).available, 1);
        assert_eq!(lock(&new.state).available, 0);
        drop((a, b));
        assert_eq!(lock(&new.state).available, 2);
        // 较早的配置快照（开始得早的任务）沿用登记的信号量，不改回 1
        assert!(Arc::ptr_eq(&limiters.semaphore(&one), &new));
        assert_eq!(limiters.semaphore(&one).permits, 2);
        // 版本更新而许可数不变：沿用同一个信号量
        let same = Limiter {
            version: 3,
            ..two.clone()
        };
        assert!(Arc::ptr_eq(&limiters.semaphore(&same), &new));
        // 之后再改回 1（更新的版本）才换
        let back = Limiter {
            permits: 1,
            version: 4,
            ..two.clone()
        };
        assert_eq!(limiters.semaphore(&back).permits, 1);
        assert_eq!(limiters.semaphore(&same).permits, 1, "版本 3 不能改回 2");
        // 其它 key 互不影响；0 按 1 处理
        let zero = Limiter {
            key: "region:b".into(),
            permits: 0,
            version: 0,
        };
        let _z = limiters.acquire(&zero, &never).unwrap();
        assert_eq!(limiters.semaphore(&zero).permits, 1);
    }
}
