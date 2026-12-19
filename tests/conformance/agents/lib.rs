//! Test262's concurrent host protocol. One scoped OS thread drives each
//! independent agent. Backing stores and messages live for one request only.
#![forbid(unsafe_code)]

use std::collections::{TryReserveError, VecDeque};
use std::error::Error;
use std::fmt;
use std::future::poll_fn;
use std::io;
use std::mem;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use jillclimb::{
    CompileError, ExecutionError, ExtensionHost, ExtensionId, Fault, HostCall, HostResult,
    Immediate, IsolatedShared, RootKey, SharedArgument, SharedError, SharedId, SharedMemory, Value,
    WaitQueue, WaitSignal, WaitSlot,
};
use jillclimb_host::Deadline;

static BLOCK_IDS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

// Limits on this test host's external work. Guest compilation, execution
// and attachment are also subject to each interpreter's resource policy.
const WORKERS: usize = 8;
const BLOCKS: usize = 8;
const WORDS: usize = 8192;
const SOURCE_UNITS: usize = 65536;
const MESSAGE_UNITS: usize = 256;
const REPORTS: usize = 256;
const TIMERS: usize = 128;
const WAITERS: usize = 64;
const TICK: Duration = Duration::from_micros(250);

const START: ExtensionId = ExtensionId::new(100);
const SEND: ExtensionId = ExtensionId::new(101);
const NEXT: ExtensionId = ExtensionId::new(102);
const SLEEP: ExtensionId = ExtensionId::new(103);
const NOW: ExtensionId = ExtensionId::new(104);
const BIND: ExtensionId = ExtensionId::new(105);
const UNIT: ExtensionId = ExtensionId::new(106);
const RECEIVE: ExtensionId = ExtensionId::new(107);
const MAXIMUM: ExtensionId = ExtensionId::new(108);
const TAG: ExtensionId = ExtensionId::new(109);
const RECEIVED: ExtensionId = ExtensionId::new(110);
const REPORT: ExtensionId = ExtensionId::new(111);
const LEAVING: ExtensionId = ExtensionId::new(112);
const COMPLETED: ExtensionId = ExtensionId::new(113);
const REJECTED: ExtensionId = ExtensionId::new(114);

const TIMER: ExtensionId = ExtensionId::new(115);

const COMMON: &[Binding] = &[
    ("sleep", 1, SLEEP),
    ("monotonicNow", 0, NOW),
    ("bind", 1, BIND),
    ("unit", 0, UNIT),
];

const PARENT: &[Binding] = &[
    ("start", 1, START),
    ("broadcast", 2, SEND),
    ("getReport", 0, NEXT),
    ("schedule", 2, TIMER),
];

const WORKER: &[Binding] = &[
    ("receiveBroadcast", 1, RECEIVE),
    ("report", 1, REPORT),
    ("leaving", 0, LEAVING),
    ("maximum", 0, MAXIMUM),
    ("tag", 0, TAG),
    ("received", 1, RECEIVED),
    ("completed", 0, COMPLETED),
    ("rejected", 0, REJECTED),
];

type Binding = (&'static str, u32, ExtensionId);

/// Synchronous suspension alone does not grant concurrent workers.
#[derive(Clone, Copy)]
pub enum AgentGrant {
    BlockingOnly,
    Concurrent { can_block: bool },
}

/// Elapsed cluster time without access to agent messages or mutable state.
pub struct ElapsedClock(Instant);

impl ElapsedClock {
    pub fn millis(&self) -> u32 {
        u32::try_from(self.0.elapsed().as_millis()).unwrap_or(u32::MAX)
    }
}

pub struct Agent<'a, 'b> {
    cluster: &'a Cluster<'b>,
    role: Role<'a>,
    text: Mutex<std::vec::IntoIter<u16>>,
    timers: Mutex<Vec<Timer>>,
}

impl<'a, 'b> Agent<'a, 'b> {
    fn new(cluster: &'a Cluster<'b>, role: Role<'a>) -> Self {
        Self {
            cluster,
            role,
            text: Mutex::new(Vec::new().into_iter()),
            timers: Mutex::default(),
        }
    }

    pub fn setup(&self) -> Option<(&'static str, impl Iterator<Item = Binding>)> {
        if matches!(self.cluster.grant, AgentGrant::BlockingOnly) {
            return None;
        }
        let (source, methods) = match self.role {
            Role::Parent(_) => (include_str!("parent.js"), PARENT),
            Role::Worker(_) => (include_str!("worker.js"), WORKER),
        };
        Some((source, COMMON.iter().chain(methods).copied()))
    }

    /// Only call after installing the worker API and compiling its script.
    pub fn ready(&self) -> Result<(), AgentError> {
        let Role::Worker(index) = self.role else {
            return Err(AgentError::Protocol);
        };
        let mut state = self.cluster.state()?;
        let worker = &mut state.workers[index];
        if worker.phase != Phase::Starting {
            return Err(AgentError::Protocol);
        }
        // The original script and each acknowledged receive callback
        // owe one observed completion, including any returned promise.
        worker.outstanding = 1;
        worker.phase = Phase::Ready;
        Ok(())
    }

    pub fn cancelled(&self) -> bool {
        if self.cluster.error.get().is_some() {
            return true;
        }
        if self.cluster.deadline.expired() {
            self.cluster.fail(AgentError::Timeout);
            return true;
        }
        false
    }

    pub fn clock(&self) -> ElapsedClock {
        ElapsedClock(self.cluster.start)
    }

    pub fn can_block(&self) -> bool {
        matches!(self.role, Role::Worker(_))
            || !matches!(
                self.cluster.grant,
                AgentGrant::Concurrent { can_block: false }
            )
    }

    pub fn queue(&self) -> &WaitQueue<'_> {
        self.cluster.queue
    }

    /// All executor threads subscribe for the duration of the request. A
    /// wake is a hint; the signal itself survives a notification racing
    /// with a poll. No per-wait handle survives a dropped future.
    pub async fn suspend(&self, signal: WaitSignal<'_>, deadline: Option<i64>) -> Option<()> {
        if !self.can_block() {
            return None;
        }
        self.until(|| {
            let due = deadline.is_some_and(|at| at <= i64::from(self.clock().millis()));
            Ok((signal.notified() || due).then_some(()))
        })
        .await
        .ok()
    }

    pub fn wake(&self) {
        self.cluster.wake();
    }

    pub fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
        self.cluster.block(key).map(|block| &block.memory)
    }

    /// Suspend only the calling agent. Poll outside every host lock.
    pub fn drive<T>(
        &self,
        mut future: Pin<&mut impl Future<Output = Result<T, ExecutionError<TryReserveError>>>>,
    ) -> Result<T, ExecutionError<TryReserveError>> {
        let mut context = Context::from_waker(Waker::noop());
        loop {
            if self.cancelled() {
                return Err(Fault::Cancelled.into());
            }
            if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
                return result;
            }
            thread::park_timeout(TICK);
        }
    }

    /// Check host tasks after the realm has exhausted its ready jobs.
    /// Remove a timer before executing it, so callback reentry into the
    /// test host cannot replay it or retain a scheduler lock.
    pub fn task(&self) -> Result<Task, Fault<TryReserveError>> {
        self.next_task().map_err(|error| {
            self.cluster.fail(error);
            Fault::Cancelled
        })
    }

    fn next_task(&self) -> Result<Task, AgentError> {
        if let Role::Worker(index) = self.role {
            let workers = self.cluster.state()?;
            let worker = &workers.workers[index];
            if worker.outstanding > 0 && worker.phase != Phase::Leaving {
                return Ok(Task::Pending);
            }
            return Ok(Task::Idle);
        }
        let mut timers = lock(&self.timers)?;
        // min_by_key keeps insertion order among identical deadlines.
        let Some((index, timer)) = timers.iter().enumerate().min_by_key(|(_, t)| t.at) else {
            return Ok(Task::Idle);
        };
        if self.cluster.start.elapsed() < timer.at {
            return Ok(Task::Pending);
        }
        Ok(Task::Ready(timers.remove(index).callback))
    }

    pub async fn extension<'call, H>(
        &self,
        call: HostCall<'call, H>,
    ) -> Option<HostResult<'call, H>>
    where
        H: ExtensionHost<Error = TryReserveError>,
    {
        match pin!(self.dispatch(call)).await {
            Ok(result) => Some(result),
            Err(error) => {
                self.cluster.fail(error);
                None
            }
        }
    }

    async fn dispatch<'call, H>(
        &self,
        mut call: HostCall<'call, H>,
    ) -> Result<HostResult<'call, H>, AgentError>
    where
        H: ExtensionHost<Error = TryReserveError>,
    {
        let (_, service) = call.grant();
        let first = call
            .arguments()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        let value = match (self.role, service) {
            (_, NOW) => Immediate::Number(f64::from(self.clock().millis())),
            (_, SLEEP) => {
                let sleep = duration(first)?;
                let start = Instant::now();
                self.until(|| Ok((start.elapsed() >= sleep).then_some(())))
                    .await?;
                Immediate::Undefined
            }
            (Role::Parent(_), TIMER) => {
                let Value::Object(_) = first else {
                    return Err(AgentError::Protocol);
                };
                let delay = call
                    .arguments()
                    .get(1)
                    .copied()
                    .ok_or(AgentError::Protocol)?;
                let at = self
                    .cluster
                    .start
                    .elapsed()
                    .checked_add(duration(delay)?)
                    .ok_or(AgentError::Limit)?;
                let mut timers = lock(&self.timers)?;
                if timers.len() >= TIMERS {
                    return Err(AgentError::Limit);
                }
                timers.try_reserve(1)?;
                let callback = call.persist(jillclimb::HostInput::Argument(0))?;
                timers.push(Timer { at, callback });
                Immediate::Undefined
            }
            (_, UNIT) => lock(&self.text)?
                .next()
                .map_or(Immediate::Null, |u| Immediate::Number(f64::from(u))),
            (Role::Parent(spawn), START) => {
                let Value::String(_) = first else {
                    return Err(AgentError::Protocol);
                };
                let source = source(call.string(jillclimb::HostInput::Argument(0))?)?;
                let index = self.cluster.state()?.start()?;
                spawn(index, source)?;
                self.until(|| {
                    Ok(
                        (self.cluster.state()?.workers[index].phase != Phase::Starting)
                            .then_some(()),
                    )
                })
                .await?;
                Immediate::Undefined
            }
            (Role::Parent(_), BIND) => match call.shared_buffer(0)? {
                Some(SharedArgument::Isolated(buffer)) => {
                    let key = self.cluster.publish(&buffer)?;
                    return Ok(HostResult::BindShared(buffer.bind(key)));
                }
                Some(SharedArgument::Bound(_)) => Immediate::Undefined,
                None => return Err(AgentError::Protocol),
            },
            (Role::Parent(_), SEND) => {
                let tag = match call.arguments().get(1) {
                    Some(&Value::String(_)) => {
                        Tag::Integer(message(call.string(jillclimb::HostInput::Argument(1))?)?)
                    }
                    Some(&Value::Number(id)) => Tag::Number(id),
                    _ => return Err(AgentError::Protocol),
                };
                let Some(SharedArgument::Bound(key)) = call.shared_buffer(0)? else {
                    return Err(AgentError::Protocol);
                };
                self.cluster.state()?.offer(Packet { key, tag })?;
                self.until(|| Ok(self.cluster.state()?.delivered())).await?;
                Immediate::Undefined
            }
            (Role::Parent(_), NEXT) => {
                let text = self.cluster.state()?.reports.pop_front();
                if let Some(units) = text {
                    *lock(&self.text)? = units.into_iter();
                    Immediate::Boolean(true)
                } else {
                    Immediate::Boolean(false)
                }
            }
            (Role::Worker(index), RECEIVE) => {
                self.until(|| {
                    self.cluster
                        .state()?
                        .receive(index, self.cluster.finished.load(Ordering::Acquire))
                })
                .await?;
                let block = self.block(index)?;
                number(block.memory.byte_length())?
            }
            (Role::Worker(index), _) => return self.worker(index, call),
            _ => return Err(AgentError::Protocol),
        };
        Ok(HostResult::Return(value))
    }

    // Keep non-suspending worker operations outside the async frame.
    fn worker<'call, H>(
        &self,
        index: usize,
        call: HostCall<'call, H>,
    ) -> Result<HostResult<'call, H>, AgentError>
    where
        H: ExtensionHost<Error = TryReserveError>,
    {
        let (_, service) = call.grant();
        let value = match service {
            MAXIMUM => match self.block(index)?.maximum {
                Some(maximum) => number(maximum)?,
                None => Immediate::Null,
            },
            TAG => {
                let state = self.cluster.state()?;
                match &state.packet(index)?.tag {
                    Tag::Number(id) => Immediate::Number(*id),
                    Tag::Integer(units) => {
                        *lock(&self.text)? = message(units)?.into_iter();
                        Immediate::Null
                    }
                }
            }
            BIND => {
                let key = self.cluster.state()?.packet(index)?.key;
                let Some(SharedArgument::Isolated(buffer)) = call.shared_buffer(0)? else {
                    return Err(AgentError::Protocol);
                };
                return Ok(HostResult::BindShared(buffer.bind(key)));
            }
            RECEIVED => {
                let Some(SharedArgument::Bound(key)) = call.shared_buffer(0)? else {
                    return Err(AgentError::Protocol);
                };
                self.cluster.state()?.acknowledge(index, key)?;
                Immediate::Undefined
            }
            REPORT => {
                let Some(&Value::String(_)) = call.arguments().first() else {
                    return Err(AgentError::Protocol);
                };
                let units = message(call.string(jillclimb::HostInput::Argument(0))?)?;
                self.cluster.state()?.report(index, units)?;
                Immediate::Undefined
            }
            LEAVING => {
                self.cluster.state()?.leave(index)?;
                Immediate::Undefined
            }
            COMPLETED => {
                let mut state = self.cluster.state()?;
                let outstanding = &mut state.workers[index].outstanding;
                *outstanding = outstanding.checked_sub(1).ok_or(AgentError::Protocol)?;
                Immediate::Undefined
            }
            REJECTED => return Err(AgentError::Rejected),
            _ => return Err(AgentError::Protocol),
        };
        Ok(HostResult::Return(value))
    }

    fn block(&self, index: usize) -> Result<&Block<'_>, AgentError> {
        let key = self.cluster.state()?.packet(index)?.key;
        self.cluster.block(key).ok_or(AgentError::Protocol)
    }

    async fn until<T>(
        &self,
        mut check: impl FnMut() -> Result<Option<T>, AgentError>,
    ) -> Result<T, AgentError> {
        poll_fn(|cx| {
            if self.cancelled() {
                return Poll::Ready(Err(AgentError::Fault(Fault::Cancelled)));
            }
            if let Some(value) = check()? {
                Poll::Ready(Ok(value))
            } else {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await
    }
}

pub enum Task {
    Ready(RootKey),
    Pending,
    Idle,
}

struct Timer {
    at: Duration,
    callback: RootKey,
}

#[derive(Clone, Copy)]
enum Role<'a> {
    Parent(&'a (dyn Fn(usize, String) -> Result<(), AgentError> + Sync)),
    Worker(usize),
}

struct Cluster<'a> {
    start: Instant,
    grant: AgentGrant,
    queue: &'a WaitQueue<'a>,
    parent: thread::Thread,
    threads: [OnceLock<thread::Thread>; WORKERS],
    deadline: Deadline,
    state: Mutex<State>,
    words: Mutex<&'a mut [AtomicU64]>,
    blocks: [OnceLock<Block<'a>>; BLOCKS],
    error: OnceLock<AgentError>,
    finished: AtomicBool,
}

impl Cluster<'_> {
    fn state(&self) -> Result<MutexGuard<'_, State>, AgentError> {
        lock(&self.state)
    }

    fn block(&self, key: SharedId) -> Option<&Block<'_>> {
        self.blocks.get(usize::try_from(key.index()).ok()?)?.get()
    }

    fn publish<H>(&self, buffer: &IsolatedShared<'_, H>) -> Result<SharedId, AgentError>
    where
        H: ExtensionHost<Error = TryReserveError>,
    {
        let maximum = buffer.maximum();
        let bytes = buffer.bytes()?;
        let count = maximum.unwrap_or(bytes.len()).div_ceil(8);
        let mut words = lock(&self.words)?;
        let slots = mem::take(&mut *words);
        let (used, unused) = slots.split_at_mut_checked(count).ok_or(AgentError::Limit)?;
        *words = unused;
        let Some(index) = self.blocks.iter().position(|cell| cell.get().is_none()) else {
            return Err(AgentError::Limit);
        };
        let memory = SharedMemory::from_bytes(&BLOCK_IDS, used, bytes, maximum)
            .and_then(|memory| memory.with_waiters(self.queue))
            .map_err(AgentError::Shared)?;
        self.blocks[index]
            .set(Block { memory, maximum })
            .map_err(|_| AgentError::Protocol)?;
        Ok(SharedId::new(index as u64))
    }

    fn wake(&self) {
        self.parent.unpark();
        for slot in &self.threads {
            if let Some(thread) = slot.get() {
                thread.unpark();
            }
        }
    }

    fn fail(&self, error: AgentError) {
        if self.error.set(error).is_ok() {
            self.wake();
        }
    }
}

struct Block<'a> {
    memory: SharedMemory<'a>,
    maximum: Option<usize>,
}

#[derive(Default)]
struct State {
    workers: Vec<Worker>,
    packet: Option<Packet>,
    reports: VecDeque<Vec<u16>>,
    count: usize,
}

impl State {
    fn start(&mut self) -> Result<usize, AgentError> {
        let index = self.workers.len();
        if index >= WORKERS {
            return Err(AgentError::Limit);
        }
        self.workers.try_reserve(1)?;
        self.workers.push(Worker {
            phase: Phase::Starting,
            outstanding: 0,
        });
        Ok(index)
    }

    fn offer(&mut self, packet: Packet) -> Result<(), AgentError> {
        if self.packet.is_some() || self.workers.iter().any(|w| w.phase != Phase::Ready) {
            return Err(AgentError::Protocol);
        }
        self.packet = Some(packet);
        for worker in &mut self.workers {
            worker.phase = Phase::Offered;
        }
        Ok(())
    }

    fn delivered(&mut self) -> Option<()> {
        if self
            .workers
            .iter()
            .any(|w| matches!(w.phase, Phase::Offered | Phase::Receiving))
        {
            return None;
        }
        self.packet.take().map(|_| ())
    }

    fn receive(&mut self, index: usize, finished: bool) -> Result<Option<()>, AgentError> {
        match self.workers[index].phase {
            Phase::Ready if !finished => Ok(None),
            Phase::Ready => Err(AgentError::MissingBroadcast),
            Phase::Offered => {
                self.workers[index].phase = Phase::Receiving;
                Ok(Some(()))
            }
            Phase::Starting | Phase::Receiving | Phase::Leaving => Err(AgentError::Protocol),
        }
    }

    fn packet(&self, index: usize) -> Result<&Packet, AgentError> {
        if self.workers[index].phase != Phase::Receiving {
            return Err(AgentError::Protocol);
        }
        self.packet.as_ref().ok_or(AgentError::Protocol)
    }

    fn acknowledge(&mut self, index: usize, key: SharedId) -> Result<(), AgentError> {
        if self.packet(index)?.key != key {
            return Err(AgentError::Protocol);
        }
        let worker = &mut self.workers[index];
        worker.outstanding = worker.outstanding.checked_add(1).ok_or(AgentError::Limit)?;
        worker.phase = Phase::Ready;
        Ok(())
    }

    fn report(&mut self, index: usize, units: Vec<u16>) -> Result<(), AgentError> {
        if self.workers[index].phase == Phase::Leaving {
            return Err(AgentError::Protocol);
        }
        if self.count >= REPORTS {
            return Err(AgentError::Limit);
        }
        self.reports.try_reserve(1)?;
        self.count += 1;
        self.reports.push_back(units);
        Ok(())
    }

    fn leave(&mut self, index: usize) -> Result<(), AgentError> {
        let worker = &mut self.workers[index];
        if worker.phase != Phase::Ready {
            return Err(AgentError::Protocol);
        }
        worker.phase = Phase::Leaving;
        Ok(())
    }

    fn finish(&self, index: usize) -> Result<(), AgentError> {
        let worker = &self.workers[index];
        if worker.outstanding != 0 {
            return Err(AgentError::MissingCompletion);
        }
        if worker.phase != Phase::Leaving {
            return Err(AgentError::MissingLeave);
        }
        Ok(())
    }
}

struct Packet {
    key: SharedId,
    tag: Tag,
}

enum Tag {
    Number(f64),
    Integer(Vec<u16>),
}

struct Worker {
    phase: Phase,
    outstanding: usize,
}

#[derive(Eq, PartialEq)]
enum Phase {
    Starting,
    Ready,
    Offered,
    Receiving,
    Leaving,
}

#[derive(Debug)]
pub enum AgentError {
    Protocol,
    Limit,
    Timeout,
    MissingLeave,
    MissingBroadcast,
    MissingCompletion,
    Rejected,
    UnhandledRejection,
    InvalidSource,
    Poisoned,
    Thread(io::Error),
    Shared(SharedError),
    Compilation(CompileError<TryReserveError>),
    Execution(ExecutionError<TryReserveError>),
    Fault(Fault<TryReserveError>),
}

impl From<TryReserveError> for AgentError {
    fn from(error: TryReserveError) -> Self {
        Self::Fault(Fault::Host(error))
    }
}

impl From<Fault<TryReserveError>> for AgentError {
    fn from(error: Fault<TryReserveError>) -> Self {
        Self::Fault(error)
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Protocol => "invalid agent protocol",
            Self::Limit => "agent host limit exceeded",
            Self::Timeout => "agent deadline exceeded",
            Self::MissingLeave => "agent terminated without leaving",
            Self::MissingBroadcast => "agent never received broadcast",
            Self::MissingCompletion => "agent callback did not complete",
            Self::Rejected => "agent callback rejected",
            Self::UnhandledRejection => "unhandled rejection in agent",
            Self::InvalidSource => "agent source is not well-formed UTF-16",
            Self::Poisoned => "agent lock poisoned",
            Self::Thread(_) => "agent thread creation failed",
            Self::Shared(error) => return error.fmt(f),
            Self::Compilation(error) => return write!(f, "agent compilation failed: {error}"),
            Self::Execution(error) => return write!(f, "agent execution failed: {error}"),
            Self::Fault(error) => return error.fmt(f),
        })
    }
}

impl Error for AgentError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Thread(error) => Some(error),
            Self::Shared(error) => Some(error),
            Self::Compilation(error) => Some(error),
            Self::Execution(error) => Some(error),
            Self::Fault(error) => Some(error),
            Self::Protocol
            | Self::Limit
            | Self::Timeout
            | Self::MissingLeave
            | Self::MissingBroadcast
            | Self::MissingCompletion
            | Self::Rejected
            | Self::UnhandledRejection
            | Self::InvalidSource
            | Self::Poisoned => None,
        }
    }
}

/// Join every agent and check its actual execution and callback completion
/// before accepting the parent response. A worker error cannot satisfy a
/// parent's negative test.
pub fn request<T>(
    grant: AgentGrant,
    deadline: Deadline,
    parent: impl FnOnce(Agent<'_, '_>) -> T,
    worker: impl Fn(Agent<'_, '_>, &str) -> Result<(), AgentError> + Sync,
) -> Result<T, AgentError> {
    let mut words = Vec::new();
    words.try_reserve_exact(WORDS)?;
    words.resize_with(WORDS, AtomicU64::default);
    let mut waits = Vec::new();
    waits.try_reserve_exact(WAITERS)?;
    waits.resize_with(WAITERS, WaitSlot::default);
    let queue = WaitQueue::new(&mut waits);
    let cluster = Cluster {
        start: Instant::now(),
        grant,
        queue: &queue,
        parent: thread::current(),
        threads: [const { OnceLock::new() }; WORKERS],
        deadline,
        state: Mutex::default(),
        words: Mutex::new(&mut words),
        blocks: [const { OnceLock::new() }; BLOCKS],
        error: OnceLock::new(),
        finished: AtomicBool::new(false),
    };
    let output = thread::scope(|scope| {
        let spawn = |index: usize, source: String| {
            let cluster = &cluster;
            let worker = &worker;
            thread::Builder::new()
                .spawn_scoped(scope, move || {
                    if cluster.threads[index].set(thread::current()).is_err() {
                        cluster.fail(AgentError::Protocol);
                        return;
                    }
                    let agent = Agent::new(cluster, Role::Worker(index));
                    let result =
                        worker(agent, &source).and_then(|()| cluster.state()?.finish(index));
                    if let Err(error) = result {
                        cluster.fail(error);
                    }
                })
                .map_err(AgentError::Thread)?;
            Ok(())
        };
        let output = parent(Agent::new(&cluster, Role::Parent(&spawn)));
        cluster.finished.store(true, Ordering::Release);
        output
    });
    if let Some(error) = cluster.error.into_inner() {
        return Err(error);
    }
    Ok(output)
}

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, AgentError> {
    mutex.lock().map_err(|_| AgentError::Poisoned)
}

fn source(units: &[u16]) -> Result<String, AgentError> {
    if units.len() > SOURCE_UNITS {
        return Err(AgentError::Limit);
    }
    let mut source = String::new();
    source.try_reserve(units.len() * 3)?;
    for c in char::decode_utf16(units.iter().copied()) {
        source.push(c.map_err(|_| AgentError::InvalidSource)?);
    }
    Ok(source)
}

fn message(units: &[u16]) -> Result<Vec<u16>, AgentError> {
    if units.len() > MESSAGE_UNITS {
        return Err(AgentError::Limit);
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(units.len())?;
    copy.extend_from_slice(units);
    Ok(copy)
}

fn duration(delay: Value) -> Result<Duration, AgentError> {
    let Value::Number(delay) = delay else {
        return Err(AgentError::Protocol);
    };
    if !delay.is_finite() || delay < 0.0 {
        return Err(AgentError::Protocol);
    }
    Duration::try_from_secs_f64(delay / 1000.0).map_err(|_| AgentError::Limit)
}

fn number(n: usize) -> Result<Immediate, AgentError> {
    Ok(Immediate::Number(f64::from(
        u32::try_from(n).map_err(|_| AgentError::Limit)?,
    )))
}
