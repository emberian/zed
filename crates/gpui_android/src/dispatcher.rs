use std::collections::{BinaryHeap, VecDeque};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use gpui::{
    PlatformDispatcher, Priority, PriorityQueueReceiver, PriorityQueueSender, RunnableVariant,
};

/// A delayed runnable, ordered by its fire instant (earliest first).
struct TimerItem {
    fire_at: Instant,
    seq: u64,
    runnable: RunnableVariant,
}
impl PartialEq for TimerItem {
    fn eq(&self, other: &Self) -> bool {
        self.fire_at == other.fire_at && self.seq == other.seq
    }
}
impl Eq for TimerItem {}
impl PartialOrd for TimerItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for TimerItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Reverse so the BinaryHeap (a max-heap) yields the earliest deadline.
        other
            .fire_at
            .cmp(&self.fire_at)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// Wakes the android event loop so it re-polls and drains the main queue.
/// Set by the platform once the `AndroidApp` is available.
pub(crate) trait MainWaker: Send + Sync {
    fn wake(&self);
}

#[derive(Default)]
struct MainQueue {
    /// FIFO of ready main-thread runnables. The android main thread is single,
    /// so strict priority ordering buys little; FIFO preserves causality and is
    /// what the gpui foreground executor relies on.
    ready: VecDeque<RunnableVariant>,
    timers: BinaryHeap<TimerItem>,
    seq: u64,
}

pub struct AndroidDispatcher {
    background_sender: PriorityQueueSender<RunnableVariant>,
    _background_threads: Vec<thread::JoinHandle<()>>,
    main_thread_id: thread::ThreadId,
    main_queue: Arc<Mutex<MainQueue>>,
    waker: Mutex<Option<Arc<dyn MainWaker>>>,
}

const MIN_THREADS: usize = 2;

impl AndroidDispatcher {
    pub fn new() -> Self {
        let (background_sender, background_receiver) = PriorityQueueReceiver::new();
        let thread_count =
            std::thread::available_parallelism().map_or(MIN_THREADS, |i| i.get().max(MIN_THREADS));

        let background_threads = (0..thread_count)
            .map(|i| {
                let receiver: PriorityQueueReceiver<RunnableVariant> = background_receiver.clone();
                std::thread::Builder::new()
                    .name(format!("gpui-android-worker-{i}"))
                    .spawn(move || {
                        for runnable in receiver.iter() {
                            runnable.run();
                        }
                    })
                    .expect("failed to spawn android worker thread")
            })
            .collect::<Vec<_>>();

        Self {
            background_sender,
            _background_threads: background_threads,
            main_thread_id: thread::current().id(),
            main_queue: Arc::new(Mutex::new(MainQueue::default())),
            waker: Mutex::new(None),
        }
    }

    /// Install the loop waker (called by the platform once `AndroidApp` exists).
    pub(crate) fn set_waker(&self, waker: Arc<dyn MainWaker>) {
        *self.waker.lock() = Some(waker);
    }

    fn wake_main(&self) {
        if let Some(waker) = self.waker.lock().as_ref() {
            waker.wake();
        }
    }

    /// Run every ready main-thread runnable, plus any timer whose deadline has
    /// passed. Returns the duration until the next timer fires, if any (so the
    /// caller can bound its `poll_events` timeout). Must be called on the main
    /// thread, from inside the android event loop.
    pub(crate) fn drain_main(&self) -> Option<Duration> {
        loop {
            let (ready, next_timer): (Vec<RunnableVariant>, Option<Duration>) = {
                let mut q = self.main_queue.lock();
                let now = Instant::now();
                // Promote any expired timers into the ready queue.
                while let Some(top) = q.timers.peek() {
                    if top.fire_at <= now {
                        let item = q.timers.pop().unwrap();
                        q.ready.push_back(item.runnable);
                    } else {
                        break;
                    }
                }
                let mut ready = Vec::new();
                while let Some(runnable) = q.ready.pop_front() {
                    ready.push(runnable);
                }
                let next_timer = q
                    .timers
                    .peek()
                    .map(|t| t.fire_at.saturating_duration_since(now));
                (ready, next_timer)
            };

            if ready.is_empty() {
                return next_timer;
            }
            for runnable in ready {
                runnable.run();
            }
            // Loop again: running a runnable may have queued more main work.
        }
    }
}

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        self.background_sender
            .send(priority, runnable)
            .unwrap_or_else(|_| panic!("android background sender returned without value"));
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, _priority: Priority) {
        self.main_queue.lock().ready.push_back(runnable);
        self.wake_main();
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        {
            let mut q = self.main_queue.lock();
            let seq = q.seq;
            q.seq += 1;
            q.timers.push(TimerItem {
                fire_at: Instant::now() + duration,
                seq,
                runnable,
            });
        }
        self.wake_main();
    }

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        std::thread::spawn(move || {
            // SAFETY: pthread_self/setschedparam are always safe to call; failure
            // is non-fatal (we just don't get the realtime class).
            unsafe {
                let thread_id = libc::pthread_self();
                let policy = libc::SCHED_FIFO;
                let mut sched_param: libc::sched_param = std::mem::zeroed();
                sched_param.sched_priority = 65;
                if libc::pthread_setschedparam(thread_id, policy, &sched_param) != 0 {
                    log::warn!("gpui_android: failed to set realtime thread priority");
                }
            }
            f();
        });
    }
}
