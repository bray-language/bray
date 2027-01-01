/// Runs tasks with the promises that Bray makes. Any worker thread can run a task, a panic reaches the one who joins
/// it, a task can be cancelled while it waits, and work that blocks a thread doesn't keep other tasks from running.
#[cfg(any(
    peer_workload = "async_output",
    peer_workload = "contended_output",
    peer_workload = "task_switches",
    peer_workload = "task_starts"
))]
mod tasks {
    use std::any::Any;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::future::{Future, poll_fn};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::{Pin, pin};
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard};
    use std::task::{Context, Poll, Wake, Waker};
    use std::thread::{JoinHandle, Thread};

    /// Why a task has no result.
    pub enum Failure {
        Panicked(Box<dyn Any + Send>),
        Cancelled,
    }

    type Job = Box<dyn FnOnce() + Send>;
    type Ready = Arc<dyn Runnable>;

    /// How often a worker looks for work of the others before it waits.
    const SEARCHES: usize = 64;

    thread_local! {
        /// The queue of the worker that runs on this thread.
        static OWN: Cell<Option<usize>> = const { Cell::new(None) };
    }

    /// Worker threads with one queue each. A worker without tasks takes those of another one.
    struct Workers {
        queues: Vec<WorkerQueue>,
        /// The workers that wait for a task, with the number of threads that run.
        rest: Mutex<Rest>,
        available: Condvar,
        /// How many workers wait or haven't started.
        resting: AtomicUsize,
        /// How many workers run work that blocks them.
        blocked: AtomicUsize,
        /// How many workers look for a task. One is enough, because it wakes the next one when it finds something.
        searching: AtomicUsize,
    }

    /// The tasks of one worker. Queues don't share a cache line, because each belongs to another thread.
    #[derive(Default)]
    #[repr(align(128))]
    struct WorkerQueue {
        tasks: Mutex<VecDeque<Ready>>,
    }

    struct Rest {
        woken: usize,
        threads: Vec<JoinHandle<()>>,
        waiting: usize,
        closed: bool,
    }

    impl Workers {
        fn new(count: usize) -> Arc<Self> {
            Arc::new(Self {
                queues: (0..count).map(|_| WorkerQueue::default()).collect(),
                rest: Mutex::new(Rest {
                    woken: 0,
                    threads: Vec::new(),
                    waiting: 0,
                    closed: false,
                }),
                available: Condvar::new(),
                resting: AtomicUsize::new(count),
                blocked: AtomicUsize::new(0),
                searching: AtomicUsize::new(0),
            })
        }

        /// Adds a task that runs before the others of its worker.
        fn push(self: &Arc<Self>, task: Ready) {
            lock(&self.queues[OWN.get().unwrap_or(0)].tasks).push_front(task);
            self.wake_one();
        }

        /// Adds the task whose turn has just ended on this worker after the others, or returns it if there are none.
        fn push_last(self: &Arc<Self>, task: Ready) -> Option<Ready> {
            let mut queue = lock(&self.queues[OWN.get().expect("a worker runs the tasks")].tasks);

            if queue.is_empty() {
                return Some(task);
            }

            queue.push_back(task);
            drop(queue);
            self.wake_one();

            None
        }

        /// Runs work that blocks this worker if another worker can run the tasks meanwhile, or gives the work back.
        fn block<T, W: FnOnce() -> T>(self: &Arc<Self>, work: W) -> Result<std::thread::Result<T>, W> {
            let own = OWN.get().expect("a worker runs the tasks");

            if self.blocked.fetch_add(1, Ordering::SeqCst) + 1 == self.queues.len() {
                self.blocked.fetch_sub(1, Ordering::SeqCst);

                return Err(work);
            }

            if !lock(&self.queues[own].tasks).is_empty() {
                self.wake_one();
            }

            let value = catch_unwind(AssertUnwindSafe(work));

            self.blocked.fetch_sub(1, Ordering::SeqCst);

            Ok(value)
        }

        fn wake_one(self: &Arc<Self>) {
            if self.searching.load(Ordering::SeqCst) > 0 || self.resting.load(Ordering::SeqCst) == 0 {
                return;
            }

            if self
                .searching
                .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }

            let mut rest = lock(&self.rest);

            if rest.waiting > rest.woken {
                rest.woken += 1;
                self.resting.fetch_sub(1, Ordering::SeqCst);
                drop(rest);
                self.available.notify_one();
            } else if rest.threads.len() < self.queues.len() && !rest.closed {
                let workers = Arc::clone(self);
                let own = rest.threads.len();

                self.resting.fetch_sub(1, Ordering::SeqCst);
                rest.threads.push(std::thread::spawn(move || workers.serve(own)));
            } else {
                self.searching.fetch_sub(1, Ordering::SeqCst);
            }
        }

        /// Runs tasks until the workers are closed. The thread starts as the one that looks for a task.
        fn serve(self: &Arc<Self>, own: usize) {
            OWN.set(Some(own));

            let mut searches = true;

            loop {
                let task = self.take(own).or_else(|| {
                    if !searches {
                        self.searching.fetch_add(1, Ordering::SeqCst);
                        searches = true;
                    }

                    (0..SEARCHES).find_map(|_| {
                        std::hint::spin_loop();

                        self.steal(own)
                    })
                });

                if std::mem::take(&mut searches) {
                    let others = self.searching.fetch_sub(1, Ordering::SeqCst) - 1;

                    if task.is_some() && others == 0 {
                        self.wake_one();
                    }
                }

                if let Some(mut task) = task {
                    while let Some(next) = task.run() {
                        task = next;
                    }
                } else if !self.wait() {
                    return;
                } else {
                    searches = true;
                }
            }
        }

        fn take(&self, own: usize) -> Option<Ready> {
            lock(&self.queues[own].tasks).pop_front()
        }

        /// Takes half of the tasks of another worker and returns the first one.
        fn steal(&self, own: usize) -> Option<Ready> {
            let count = self.queues.len();

            (0..count).map(|step| (own + step) % count).find_map(|other| {
                let mut queue = lock(&self.queues[other].tasks);
                let taken = queue.len().div_ceil(2);
                let mut stolen = queue.drain(..taken).collect::<VecDeque<_>>();

                drop(queue);

                let first = stolen.pop_front()?;

                lock(&self.queues[own].tasks).append(&mut stolen);

                Some(first)
            })
        }

        /// Waits until another thread wakes this one to look for a task, or returns false when there won't be any.
        fn wait(&self) -> bool {
            let mut rest = lock(&self.rest);

            self.resting.fetch_add(1, Ordering::SeqCst);

            // A task that arrived before this worker counted as resting didn't wake it.
            if self.queues.iter().any(|queue| !lock(&queue.tasks).is_empty())
                && self
                    .searching
                    .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                self.resting.fetch_sub(1, Ordering::SeqCst);

                return true;
            }

            rest.waiting += 1;

            while rest.woken == 0 && !rest.closed {
                rest = self.available.wait(rest).expect("no holder panics");
            }

            rest.waiting -= 1;

            if rest.woken == 0 {
                return false;
            }

            rest.woken -= 1;

            true
        }

        fn close(&self) {
            let threads = {
                let mut rest = lock(&self.rest);

                rest.closed = true;

                std::mem::take(&mut rest.threads)
            };

            self.available.notify_all();

            for thread in threads {
                thread.join().expect("no worker panics");
            }
        }
    }

    /// Threads for work that blocks. A thread starts when work arrives and no other one waits for it.
    struct Helpers {
        queue: Mutex<Queue>,
        available: Condvar,
        limit: usize,
    }

    struct Queue {
        work: VecDeque<Job>,
        idle: usize,
        threads: Vec<JoinHandle<()>>,
        closed: bool,
    }

    impl Helpers {
        fn new(limit: usize) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(Queue {
                    work: VecDeque::new(),
                    idle: 0,
                    threads: Vec::new(),
                    closed: false,
                }),
                available: Condvar::new(),
                limit,
            })
        }

        fn push(self: &Arc<Self>, work: Job) {
            let mut queue = lock(&self.queue);

            queue.work.push_back(work);

            if queue.idle > 0 {
                drop(queue);
                self.available.notify_one();
            } else if queue.threads.len() < self.limit && !queue.closed {
                let pool = Arc::clone(self);

                queue.threads.push(std::thread::spawn(move || pool.serve()));
            }
        }

        fn serve(&self) {
            let mut queue = lock(&self.queue);

            loop {
                if let Some(work) = queue.work.pop_front() {
                    drop(queue);
                    work();
                    queue = lock(&self.queue);
                } else if queue.closed {
                    return;
                } else {
                    queue.idle += 1;
                    queue = self.available.wait(queue).expect("no holder panics");
                    queue.idle -= 1;
                }
            }
        }

        fn close(&self) {
            let threads = {
                let mut queue = lock(&self.queue);

                queue.closed = true;

                std::mem::take(&mut queue.threads)
            };

            self.available.notify_all();

            for thread in threads {
                thread.join().expect("no worker panics");
            }
        }
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().expect("no holder panics")
    }

    #[derive(Clone)]
    pub struct Executor {
        workers: Arc<Workers>,
        blocking: Arc<Helpers>,
    }

    const WAITING: u8 = 0;
    const READY: u8 = 1;
    const RUNNING: u8 = 2;
    const WOKEN: u8 = 3;
    const ENDED: u8 = 4;

    struct Task<F: Future> {
        state: AtomicU8,
        cancelled: AtomicBool,
        workers: Arc<Workers>,
        future: Mutex<Option<Pin<Box<F>>>>,
        outcome: Mutex<Outcome<F::Output>>,
    }

    struct Outcome<T> {
        value: Option<Result<T, Failure>>,
        waiter: Option<Waker>,
    }

    impl<T> Outcome<T> {
        fn poll(&mut self, context: &mut Context<'_>) -> Poll<Result<T, Failure>> {
            match self.value.take() {
                Some(value) => Poll::Ready(value),
                None => {
                    self.waiter = Some(context.waker().clone());

                    Poll::Pending
                }
            }
        }
    }

    trait Runnable: Send + Sync {
        /// Gives the task a turn, and returns it if it can have the next one at once.
        fn run(self: Arc<Self>) -> Option<Ready>;
    }

    /// The task as its owner sees it.
    trait Joinable<T>: Send + Sync {
        fn outcome(&self) -> MutexGuard<'_, Outcome<T>>;

        fn cancel(self: Arc<Self>);
    }

    impl<F> Runnable for Task<F>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        fn run(self: Arc<Self>) -> Option<Ready> {
            self.state.store(RUNNING, Ordering::Release);

            let waker = Waker::from(Arc::clone(&self));
            let mut future = lock(&self.future);
            let running = future.as_mut().expect("a task runs until it ends");

            let result = if self.cancelled.load(Ordering::Acquire) {
                Err(Failure::Cancelled)
            } else {
                match catch_unwind(AssertUnwindSafe(|| running.as_mut().poll(&mut Context::from_waker(&waker)))) {
                    Ok(Poll::Ready(value)) => Ok(value),
                    Ok(Poll::Pending) => {
                        drop(future);

                        if self
                            .state
                            .compare_exchange(RUNNING, WAITING, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                        {
                            self.state.store(READY, Ordering::Release);

                            // All tasks share the count of the workers, so the task is cloned instead.
                            return self.workers.push_last(Arc::clone(&self) as Ready);
                        }

                        return None;
                    }
                    Err(report) => Err(Failure::Panicked(report)),
                }
            };

            *future = None;

            drop(future);
            self.state.store(ENDED, Ordering::Release);

            let mut outcome = lock(&self.outcome);

            outcome.value = Some(result);

            let waiter = outcome.waiter.take();

            drop(outcome);

            if let Some(waiter) = waiter {
                waiter.wake();
            }

            None
        }
    }

    impl<F> Wake for Task<F>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        fn wake(self: Arc<Self>) {
            let woken = self
                .state
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| match state {
                    WAITING => Some(READY),
                    RUNNING => Some(WOKEN),
                    _ => None,
                });

            if woken == Ok(WAITING) {
                self.workers.push(Arc::clone(&self) as Ready);
            }
        }
    }

    impl<F> Joinable<F::Output> for Task<F>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        fn outcome(&self) -> MutexGuard<'_, Outcome<F::Output>> {
            lock(&self.outcome)
        }

        fn cancel(self: Arc<Self>) {
            self.cancelled.store(true, Ordering::Release);
            self.wake();
        }
    }

    /// A started task. It is cancelled when nobody joins it.
    pub struct Join<T> {
        task: Option<Arc<dyn Joinable<T>>>,
    }

    impl<T> Future for Join<T> {
        type Output = Result<T, Failure>;

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
            let task = self.task.as_ref().expect("a task is joined once");
            let result = task.outcome().poll(context);

            if result.is_ready() {
                self.task = None;
            }

            result
        }
    }

    impl<T> Drop for Join<T> {
        fn drop(&mut self) {
            if let Some(task) = self.task.take() {
                task.cancel();
            }
        }
    }

    struct ThreadWaker(Thread);

    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    impl Executor {
        pub fn new() -> Self {
            let processors = std::thread::available_parallelism().map_or(1, usize::from);

            // The second worker runs tasks while the first one is blocked.
            Self {
                workers: Workers::new(processors.max(2)),
                blocking: Helpers::new(512),
            }
        }

        pub fn start<F>(&self, future: F) -> Join<F::Output>
        where
            F: Future + Send + 'static,
            F::Output: Send + 'static,
        {
            let task = Arc::new(Task {
                state: AtomicU8::new(READY),
                cancelled: AtomicBool::new(false),
                workers: Arc::clone(&self.workers),
                future: Mutex::new(Some(Box::pin(future))),
                outcome: Mutex::new(Outcome { value: None, waiter: None }),
            });

            self.workers.push(Arc::clone(&task) as Ready);

            Join { task: Some(task) }
        }

        /// Runs work that can block a thread without keeping tasks from running.
        #[cfg(any(peer_workload = "async_output", peer_workload = "contended_output"))]
        pub async fn block<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Result<T, Failure> {
            let work = match self.workers.block(work) {
                Ok(value) => return value.map_err(Failure::Panicked),
                Err(work) => work,
            };

            let outcome = Arc::new(Mutex::new(Outcome { value: None, waiter: None }));
            let shared = Arc::clone(&outcome);

            self.blocking.push(Box::new(move || {
                let value = catch_unwind(AssertUnwindSafe(work)).map_err(Failure::Panicked);
                let mut outcome = lock(&shared);

                outcome.value = Some(value);

                let waiter = outcome.waiter.take();

                drop(outcome);

                if let Some(waiter) = waiter {
                    waiter.wake();
                }
            }));

            poll_fn(|context| lock(&outcome).poll(context)).await
        }

        /// Runs a future as a task until it completes, and ends all threads then.
        pub fn run<T: Send + 'static>(&self, future: impl Future<Output = T> + Send + 'static) -> Result<T, Failure> {
            let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
            let mut context = Context::from_waker(&waker);
            let mut future = pin!(self.start(future));

            let value = loop {
                match future.as_mut().poll(&mut context) {
                    Poll::Ready(value) => break value,
                    Poll::Pending => std::thread::park(),
                }
            };

            self.workers.close();
            self.blocking.close();

            value
        }
    }

    #[cfg(peer_workload = "task_switches")]
    pub struct Yield {
        pub yielded: bool,
    }

    #[cfg(peer_workload = "task_switches")]
    impl Future for Yield {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
            if self.yielded {
                return Poll::Ready(());
            }

            self.yielded = true;
            context.waker().wake_by_ref();

            Poll::Pending
        }
    }
}

#[cfg(any(peer_workload = "async_output", peer_workload = "contended_output"))]
async fn write_output(executor: tasks::Executor, count: usize) -> bool {
    for _ in 0..count {
        if !matches!(executor.block(write_standard_output).await, Ok(true)) {
            return false;
        }
    }

    true
}

#[cfg(peer_workload = "async_output")]
fn workload() -> bool {
    let executor = tasks::Executor::new();
    let starter = executor.clone();

    let written = executor.run(async move { starter.start(write_output(starter.clone(), 128)).await });

    matches!(written, Ok(Ok(true)))
}

#[cfg(peer_workload = "contended_output")]
fn workload() -> bool {
    let executor = tasks::Executor::new();
    let starter = executor.clone();

    let written = executor.run(async move {
        let first = starter.start(write_output(starter.clone(), 64));
        let second = starter.start(write_output(starter.clone(), 64));

        matches!(first.await, Ok(true)) && matches!(second.await, Ok(true))
    });

    matches!(written, Ok(true))
}

#[cfg(peer_workload = "task_switches")]
async fn take_turns(count: usize) -> usize {
    let mut turns = 0;

    while turns < count {
        tasks::Yield { yielded: false }.await;
        turns += 1;
    }

    turns
}

#[cfg(peer_workload = "task_switches")]
fn workload() -> bool {
    let executor = tasks::Executor::new();
    let starter = executor.clone();

    let turns = executor.run(async move {
        let first = starter.start(take_turns(8_192));
        let second = starter.start(take_turns(8_192));

        Ok::<_, tasks::Failure>(first.await? + second.await?)
    });

    matches!(turns, Ok(Ok(16_384)))
}

#[cfg(peer_workload = "task_starts")]
async fn next_value(value: u64) -> u64 {
    let first = value ^ (value << 13);
    let second = first ^ (first >> 7);

    second ^ (second << 17)
}

#[cfg(peer_workload = "task_starts")]
fn workload() -> bool {
    let executor = tasks::Executor::new();
    let starter = executor.clone();

    let value = executor.run(async move {
        let mut value = 88_172_645_463_325_252;

        for _ in 0..1_024 {
            value = starter.start(next_value(value)).await?;
        }

        Ok::<_, tasks::Failure>(value)
    });

    matches!(value, Ok(Ok(4_723_409_133_481_682_248)))
}
