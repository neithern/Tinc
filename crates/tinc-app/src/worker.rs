//! 进程级懒启动常驻后台 worker 与零依赖轻量 `async/.await` 编排封装（纯 `std`，零外部依赖）。
//!
//! 采用「统一 `async/.await` 编排外观 + 专用常驻 worker 执行层」分层：
//! - **编排层**：[`spawn_async`] 在单条懒启动的 `tinc-async` 调度线程上运行 `Future`，
//!   返回的 [`TaskHandle`] 在 `Drop` 时自动取消未完成任务，调用 [`TaskHandle::detach`] 可转交后台运行。
//! - **执行层**：高频/专用域各自保留独立常驻线程与队列策略，避免互相抢线程或队头阻塞：
//!   - [`FifoWorker`]：按提交顺序 FIFO 消费（`mpsc::channel`），支持同步 [`FifoWorker::send`] 与异步 [`FifoWorker::call`]。
//!   - [`QueueWorker`]：支持自定义入队合并、覆盖或优先级的 `Mutex + Condvar` worker，
//!     内置 [`LatestSlot`] 用于「最新覆盖」语义，支持 [`QueueWorker::update`] 与 [`QueueWorker::call`]。

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

// ---------------------------------------------------------------------------
// 轻量 Oneshot（纯 std::sync + Waker，供专用 worker 向 async 编排层回传结果）
// ---------------------------------------------------------------------------

struct OneshotState<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

/// 一次性异步结果发送端；若未调用 [`OneshotTx::send`] 即被丢弃（例如被 `LatestSlot` 覆盖），
/// 对应的 [`OneshotRx`] 会立即以 `None` 完成，避免 `.await` 永久挂起。
pub(crate) struct OneshotTx<T>(Arc<Mutex<OneshotState<T>>>);

/// 一次性异步结果接收端（实现 `Future<Output = Option<T>>`）。
pub(crate) struct OneshotRx<T>(Arc<Mutex<OneshotState<T>>>);

/// 创建一对一次性异步通道。
pub(crate) fn oneshot<T>() -> (OneshotTx<T>, OneshotRx<T>) {
    let state = Arc::new(Mutex::new(OneshotState {
        value: None,
        closed: false,
        waker: None,
    }));
    (OneshotTx(Arc::clone(&state)), OneshotRx(state))
}

impl<T> OneshotTx<T> {
    /// 写入结果并唤醒等待中的 [`OneshotRx`]。
    pub(crate) fn send(self, value: T) {
        let waker = {
            let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
            st.value = Some(value);
            st.closed = true;
            st.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> Drop for OneshotTx<T> {
    fn drop(&mut self) {
        let waker = {
            let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return;
            }
            st.closed = true;
            st.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> Drop for OneshotRx<T> {
    fn drop(&mut self) {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        st.waker = None;
    }
}

impl<T> Future for OneshotRx<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(val) = st.value.take() {
            return Poll::Ready(Some(val));
        }
        if st.closed {
            return Poll::Ready(None);
        }
        st.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

// ---------------------------------------------------------------------------
// 轻量单线程懒启动 Async 编排调度器（tinc-async）
// ---------------------------------------------------------------------------

type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
type AsyncReadyQueue = Arc<(Mutex<VecDeque<Arc<TaskNode>>>, Condvar)>;

struct TaskNode {
    future: Mutex<Option<BoxFuture>>,
    queued: AtomicBool,
    canceled: AtomicBool,
    queue: AsyncReadyQueue,
}

fn enqueue_task_node(node: &Arc<TaskNode>) {
    if !node.queued.swap(true, Ordering::AcqRel) {
        let (lock, cvar) = &*node.queue;
        {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(Arc::clone(node));
        }
        cvar.notify_one();
    }
}

impl Wake for TaskNode {
    fn wake(self: Arc<Self>) {
        if !self.canceled.load(Ordering::Acquire) {
            enqueue_task_node(&self);
        }
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.canceled.load(Ordering::Acquire) {
            enqueue_task_node(self);
        }
    }
}

static ASYNC_EXECUTOR: OnceLock<Option<AsyncReadyQueue>> = OnceLock::new();

fn async_executor_queue() -> Option<&'static AsyncReadyQueue> {
    let shared = ASYNC_EXECUTOR
        .get_or_init(|| {
            let queue: AsyncReadyQueue = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
            let worker = Arc::clone(&queue);
            std::thread::Builder::new()
                .name("tinc-async".to_owned())
                .spawn(move || {
                    let (lock, cvar) = &*worker;
                    loop {
                        let node = {
                            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                if let Some(next) = q.pop_front() {
                                    break next;
                                }
                                q = cvar.wait(q).unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        // 先复位 queued 再 poll，避免 poll 期间并发 wake 丢失唤醒。
                        node.queued.store(false, Ordering::Release);
                        let mut guard = node.future.lock().unwrap_or_else(|e| e.into_inner());
                        if node.canceled.load(Ordering::Acquire) {
                            *guard = None;
                            continue;
                        }
                        if let Some(fut) = guard.as_mut() {
                            let waker = Waker::from(Arc::clone(&node));
                            let mut cx = Context::from_waker(&waker);
                            if fut.as_mut().poll(&mut cx).is_ready()
                                || node.canceled.load(Ordering::Acquire)
                            {
                                *guard = None;
                            }
                        }
                    }
                })
                .ok()
                .map(|_| queue)
        })
        .as_ref()?;
    if Arc::strong_count(shared) < 2 {
        return None;
    }
    Some(shared)
}

/// 异步任务句柄；被 `Drop` 时自动取消未完成任务（不阻塞调用线程），调用 [`TaskHandle::detach`] 可脱离托管。
pub(crate) struct TaskHandle(Option<Arc<TaskNode>>);

impl TaskHandle {
    /// 放弃取消托管，让任务在后台运行至自然结束。
    pub(crate) fn detach(mut self) {
        self.0.take();
    }
}

impl Drop for TaskHandle {
    fn drop(&mut self) {
        let Some(node) = self.0.take() else {
            return;
        };
        node.canceled.store(true, Ordering::Release);
        if let Ok(mut guard) = node.future.try_lock() {
            *guard = None;
        } else {
            // 正在被调度线程 poll：重新入队，待当前 poll 返回后由调度线程立即释放 Future。
            enqueue_task_node(&node);
        }
    }
}

/// 将轻量异步编排任务投递到懒启动的 `tinc-async` 调度线程；
/// **严禁**在其中直接调用同步阻塞 I/O，阻塞操作应下沉到专用 `FifoWorker` / `QueueWorker` 或 [`spawn_blocking`]。
pub(crate) fn spawn_async<F>(future: F) -> Option<TaskHandle>
where
    F: Future<Output = ()> + Send + 'static,
{
    let queue = async_executor_queue()?;
    let node = Arc::new(TaskNode {
        future: Mutex::new(Some(Box::pin(future))),
        queued: AtomicBool::new(false),
        canceled: AtomicBool::new(false),
        queue: Arc::clone(queue),
    });
    enqueue_task_node(&node);
    Some(TaskHandle(Some(node)))
}

// ---------------------------------------------------------------------------
// 通用受限惰性阻塞线程池（0 → BLOCKING_MAX_THREADS，空闲 30s 自动回收）
// ---------------------------------------------------------------------------

const BLOCKING_MAX_THREADS: usize = 16;
const BLOCKING_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

type BlockingTask = Box<dyn FnOnce() + Send + 'static>;

struct BlockingPoolState {
    queue: VecDeque<BlockingTask>,
    alive: usize,
    idle: usize,
    next_id: usize,
}

impl BlockingPoolState {
    fn reserve_worker(&mut self) -> usize {
        self.alive += 1;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }
}

type BlockingPool = Arc<(Mutex<BlockingPoolState>, Condvar)>;

static BLOCKING_POOL: OnceLock<BlockingPool> = OnceLock::new();

fn blocking_pool() -> &'static BlockingPool {
    BLOCKING_POOL.get_or_init(|| {
        Arc::new((
            Mutex::new(BlockingPoolState {
                queue: VecDeque::new(),
                alive: 0,
                idle: 0,
                next_id: 0,
            }),
            Condvar::new(),
        ))
    })
}

struct BlockingWorkerGuard(BlockingPool);

impl Drop for BlockingWorkerGuard {
    fn drop(&mut self) {
        let respawn_id = {
            let (lock, _) = &*self.0;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.alive = st.alive.saturating_sub(1);
            if st.alive == 0 && !st.queue.is_empty() {
                Some(st.reserve_worker())
            } else {
                None
            }
        };
        if let Some(id) = respawn_id
            && !spawn_blocking_worker(&self.0, id)
        {
            let (lock, _) = &*self.0;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.alive = st.alive.saturating_sub(1);
        }
    }
}

fn spawn_blocking_worker(pool: &BlockingPool, worker_id: usize) -> bool {
    let worker_pool = Arc::clone(pool);
    std::thread::Builder::new()
        .name(format!("tinc-bg-{worker_id}"))
        .spawn(move || {
            let _guard = BlockingWorkerGuard(Arc::clone(&worker_pool));
            let (lock, cvar) = &*worker_pool;
            loop {
                let task = {
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(t) = st.queue.pop_front() {
                        t
                    } else {
                        st.idle += 1;
                        let (mut st, wait_res) = cvar
                            .wait_timeout(st, BLOCKING_IDLE_TIMEOUT)
                            .unwrap_or_else(|e| e.into_inner());
                        st.idle = st.idle.saturating_sub(1);
                        if let Some(t) = st.queue.pop_front() {
                            t
                        } else if wait_res.timed_out() {
                            break;
                        } else {
                            continue;
                        }
                    }
                };
                task();
            }
        })
        .is_ok()
}

/// 将零散阻塞任务投递到受限惰性线程池（0 → 16 线程，空闲 30s 自动回收）；
/// 返回 `false` 表示当前无存活线程且创建新线程失败，任务不会被滞留。
pub(crate) fn run_blocking(task: impl FnOnce() + Send + 'static) -> bool {
    let pool = blocking_pool();
    let (lock, cvar) = &**pool;
    let mut pending_task: Option<BlockingTask> = Some(Box::new(task));
    let spawn_id = {
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.alive > 0 {
            if let Some(t) = pending_task.take() {
                st.queue.push_back(t);
            }
            // 按 `queue.len() > idle` 判断扩容，避免并发突发时两个任务都看到 `idle == 1` 而串行排队。
            if st.queue.len() > st.idle && st.alive < BLOCKING_MAX_THREADS {
                Some(st.reserve_worker())
            } else {
                None
            }
        } else {
            // 尚无存活线程：先预留名额、待首个 worker 启动成功后再入队，避免启动失败时误删他人任务或滞留。
            Some(st.reserve_worker())
        }
    };
    if let Some(id) = spawn_id {
        if spawn_blocking_worker(pool, id) {
            if let Some(t) = pending_task.take() {
                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                st.queue.push_back(t);
            }
        } else {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.alive = st.alive.saturating_sub(1);
            if let Some(t) = pending_task.take() {
                if st.alive > 0 {
                    st.queue.push_back(t);
                } else {
                    return false;
                }
            }
        }
    }
    cvar.notify_one();
    true
}

/// 以 `async/.await` 方式在通用阻塞线程池中执行闭包并返回结果 Future；
/// 若线程池无法启动工作线程则同步返回 `None`。
#[allow(dead_code)]
pub(crate) fn spawn_blocking<F, R>(task: F) -> Option<OneshotRx<R>>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = oneshot();
    run_blocking(move || tx.send(task())).then_some(rx)
}

// ---------------------------------------------------------------------------
// 专用常驻 worker 执行层（FifoWorker / QueueWorker / LatestSlot）
// ---------------------------------------------------------------------------

/// 懒启动的 FIFO 单条常驻 worker（基于无界 `mpsc::channel`）。
pub(crate) struct FifoWorker<T: Send + 'static> {
    name: &'static str,
    run: fn(T),
    tx: OnceLock<Option<mpsc::Sender<T>>>,
}

impl<T: Send + 'static> FifoWorker<T> {
    /// 声明一条尚未启动的常驻 FIFO worker（可放入 `static`）。
    pub(crate) const fn new(name: &'static str, run: fn(T)) -> Self {
        Self {
            name,
            run,
            tx: OnceLock::new(),
        }
    }

    fn ensure_tx(&self) -> Option<&mpsc::Sender<T>> {
        self.tx
            .get_or_init(|| {
                let (tx, rx) = mpsc::channel::<T>();
                let run = self.run;
                std::thread::Builder::new()
                    .name(self.name.to_owned())
                    .spawn(move || {
                        while let Ok(job) = rx.recv() {
                            run(job);
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()
    }

    /// 投递任务到常驻 worker；线程启动失败或 worker 已退出时返回 `false`，由调用方决定降级路径。
    pub(crate) fn send(&self, job: T) -> bool {
        self.ensure_tx().is_some_and(|tx| tx.send(job).is_ok())
    }

    /// 以 `async/.await` 方式调用专用 FIFO worker；投递失败时同步返回 `None`。
    pub(crate) fn call<R: Send + 'static>(
        &self,
        make_job: impl FnOnce(OneshotTx<R>) -> T,
    ) -> Option<OneshotRx<R>> {
        let (tx, rx) = oneshot();
        self.send(make_job(tx)).then_some(rx)
    }
}

/// 供 [`QueueWorker`] 消费的自定义任务队列。
pub(crate) trait WorkerQueue: Default + Send + 'static {
    type Job: Send;

    /// 取出下一条待执行任务；队列为空时返回 `None`，worker 将挂起等待唤醒。
    fn pop_next(&mut self) -> Option<Self::Job>;
}

/// 单槽「最新覆盖」队列：只保留最新一条未消费任务，适合悬停探测、防抖刷新等场景。
pub(crate) struct LatestSlot<T>(Option<T>);

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> LatestSlot<T> {
    /// 写入最新任务；若槽位里已有未消费的旧任务，返回旧任务供调用方清理伴随状态。
    pub(crate) fn replace(&mut self, job: T) -> Option<T> {
        self.0.replace(job)
    }
}

impl<T: Send + 'static> WorkerQueue for LatestSlot<T> {
    type Job = T;

    fn pop_next(&mut self) -> Option<Self::Job> {
        self.0.take()
    }
}

type QueueSlot<Q> = Arc<(Mutex<Q>, Condvar)>;

/// 懒启动的自定义队列单条常驻 worker（基于 `Mutex<Q> + Condvar`）。
pub(crate) struct QueueWorker<Q: WorkerQueue> {
    name: &'static str,
    run: fn(Q::Job),
    slot: OnceLock<Option<QueueSlot<Q>>>,
}

impl<Q: WorkerQueue> QueueWorker<Q> {
    /// 声明一条尚未启动的常驻队列 worker（可放入 `static`）。
    pub(crate) const fn new(name: &'static str, run: fn(Q::Job)) -> Self {
        Self {
            name,
            run,
            slot: OnceLock::new(),
        }
    }

    fn ensure_slot(&self) -> Option<&QueueSlot<Q>> {
        self.slot
            .get_or_init(|| {
                let shared = Arc::new((Mutex::new(Q::default()), Condvar::new()));
                let worker = Arc::clone(&shared);
                let run = self.run;
                std::thread::Builder::new()
                    .name(self.name.to_owned())
                    .spawn(move || {
                        let (lock, cvar) = &*worker;
                        loop {
                            let job = {
                                let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                                loop {
                                    if let Some(next) = q.pop_next() {
                                        break next;
                                    }
                                    q = cvar.wait(q).unwrap_or_else(|e| e.into_inner());
                                }
                            };
                            run(job);
                        }
                    })
                    .ok()
                    .map(|_| shared)
            })
            .as_ref()
    }

    /// 在锁内更新队列并在释放锁后唤醒 worker；若 worker 线程启动失败或已异常退出返回 `None`。
    pub(crate) fn update<R>(&self, f: impl FnOnce(&mut Q) -> R) -> Option<R> {
        let shared = self.ensure_slot()?;
        // worker 线程持有 `Arc` 的第二份强引用；若因 panic 意外退出，强引用降为 1，避免继续无声堆积任务。
        if Arc::strong_count(shared) < 2 {
            return None;
        }
        let (lock, cvar) = &**shared;
        let out = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut q)
        };
        cvar.notify_one();
        Some(out)
    }

    /// 以 `async/.await` 方式向专用队列 worker 提交任务并附带一次性回传通道；
    /// 若 worker 不可用返回 `None`，否则返回 `(队列更新结果, OneshotRx)`。
    #[allow(dead_code)]
    pub(crate) fn call<R: Send + 'static, U>(
        &self,
        f: impl FnOnce(&mut Q, OneshotTx<R>) -> U,
    ) -> Option<(U, OneshotRx<R>)> {
        let (tx, rx) = oneshot();
        let out = self.update(|q| f(q, tx))?;
        Some((out, rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn fifo_worker_runs_jobs_in_order() {
        static WORKER: FifoWorker<(u32, mpsc::Sender<u32>)> =
            FifoWorker::new("tinc-test-fifo", |(v, tx)| {
                let _ = tx.send(v);
            });
        let (tx, rx) = mpsc::channel();
        for i in 1..=4 {
            assert!(WORKER.send((i, tx.clone())));
        }
        let got: Vec<u32> = (0..4)
            .map(|_| rx.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect();
        assert_eq!(got, vec![1, 2, 3, 4]);
    }

    #[test]
    fn latest_slot_replaces_pending_item_and_pops_latest() {
        let mut slot = LatestSlot::default();
        assert_eq!(slot.replace(1), None);
        assert_eq!(slot.replace(2), Some(1));
        assert_eq!(slot.pop_next(), Some(2));
        assert_eq!(slot.pop_next(), None);
    }

    #[test]
    fn queue_worker_wakes_and_runs_latest_slot_job() {
        static WORKER: QueueWorker<LatestSlot<(u32, mpsc::Sender<u32>)>> =
            QueueWorker::new("tinc-test-queue", |(v, tx): (u32, mpsc::Sender<u32>)| {
                let _ = tx.send(v);
            });
        let (tx, rx) = mpsc::channel();
        assert!(WORKER.update(|q| q.replace((42, tx))).is_some());
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
    }

    #[test]
    fn async_facade_awaits_dedicated_fifo_and_queue_workers() {
        static DOUBLE_WORKER: FifoWorker<(u32, OneshotTx<u32>)> =
            FifoWorker::new("tinc-test-async-fifo", |(v, reply)| {
                reply.send(v * 2);
            });
        static ADD_WORKER: QueueWorker<LatestSlot<(u32, OneshotTx<u32>)>> =
            QueueWorker::new("tinc-test-async-queue", |(v, reply): (u32, OneshotTx<u32>)| {
                reply.send(v + 5);
            });

        let (done_tx, done_rx) = mpsc::channel();
        let handle = spawn_async(async move {
            let a = DOUBLE_WORKER
                .call(|reply| (10, reply))
                .unwrap()
                .await
                .unwrap();
            let (_, rx) = ADD_WORKER.call(|q, reply| q.replace((a, reply))).unwrap();
            let b = rx.await.unwrap();
            let _ = done_tx.send(b);
        })
        .unwrap();
        handle.detach();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 25);
    }

    #[test]
    fn dropped_oneshot_tx_resolves_to_none_and_task_handle_cancels_on_drop() {
        let (tx, rx) = oneshot::<u32>();
        drop(tx);
        let (done_tx, done_rx) = mpsc::channel();
        spawn_async(async move {
            let _ = done_tx.send(rx.await);
        })
        .unwrap()
        .detach();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), None);

        // 丢弃未完成任务的 TaskHandle 会触发取消，后续步骤不再执行。
        let (hold_tx, hold_rx) = oneshot::<u32>();
        let ran_after_await = Arc::new(AtomicBool::new(false));
        let ran_bg = Arc::clone(&ran_after_await);
        let handle = spawn_async(async move {
            let _ = hold_rx.await;
            ran_bg.store(true, Ordering::Release);
        })
        .unwrap();
        drop(handle);
        hold_tx.send(1);
        std::thread::sleep(Duration::from_millis(20));
        assert!(!ran_after_await.load(Ordering::Acquire));
    }

    #[test]
    fn blocking_pool_runs_parallel_and_awaits_result() {
        let (done_tx, done_rx) = mpsc::channel();
        spawn_async(async move {
            let a = spawn_blocking(|| 19u32).unwrap();
            let b = spawn_blocking(|| 23u32).unwrap();
            let sum = a.await.unwrap() + b.await.unwrap();
            let _ = done_tx.send(sum);
        })
        .unwrap()
        .detach();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
    }
}
