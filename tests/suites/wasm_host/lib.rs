//! Local, fallible Wasm test host with a scheduler-controlled fuel pump.
#![forbid(unsafe_code)]

use std::future::{Future, poll_fn};
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use wast::Wat;
use wast::parser::{ParseBuffer, parse};
use willclimb::{
    Allocation, Buffer, Error, Extern, FuelLock, FuelPump, FuelState, Host, HostError, PumpError,
    Record, Request, SnapshotError, SnapshotReader, SnapshotWriter, Storage, Value,
};

pub struct Local {
    pub pump: FuelPump<Slot>,
    pub cancelled: AtomicBool,
    pub calls: AtomicUsize,
    pub reservations: Arc<AtomicUsize>,
    pub capacity_bytes: usize,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            pump: FuelPump::new(),
            cancelled: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            reservations: Arc::default(),
            // Guests can request far more address space than test workers have.
            capacity_bytes: 64 * 1024 * 1024,
        }
    }
}

impl Storage for Local {
    type Buffer<T: Send + Sync> = Slots<T>;

    fn buffer<T>(&self) -> Slots<T>
    where
        T: Send + Sync,
    {
        Slots {
            values: Vec::new(),
            reservations: Arc::clone(&self.reservations),
            capacity_bytes: self.capacity_bytes,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

impl Host for Local {
    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }

    async fn call(
        &self,
        key: u32,
        arguments: &[Value],
        results: &mut [Value],
    ) -> Result<(), HostError> {
        match (key, arguments, results) {
            (1 | 2, [Value::I32(input)], [result]) => {
                self.calls.fetch_add(1, SeqCst);
                if key == 2 {
                    let mut pending = true;
                    poll_fn(|cx| {
                        if pending {
                            pending = false;
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        } else {
                            Poll::Ready(())
                        }
                    })
                    .await;
                }
                *result = Value::I32(*input);
                Ok(())
            }
            _ => Err(HostError::Denied),
        }
    }
}

pub struct Slot(Mutex<FuelState>);

impl FuelLock for Slot {
    fn new(state: FuelState) -> Self {
        Self(Mutex::new(state))
    }

    fn with<T>(&self, edit: impl FnOnce(&mut FuelState) -> T) -> T {
        edit(&mut self.0.lock().unwrap())
    }
}

pub struct Slots<T> {
    values: Vec<T>,
    reservations: Arc<AtomicUsize>,
    capacity_bytes: usize,
}

impl<T> AsRef<[T]> for Slots<T> {
    fn as_ref(&self) -> &[T] {
        &self.values
    }
}

impl<T> AsMut<[T]> for Slots<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.values
    }
}

impl<T: Send + Sync> Buffer<T> for Slots<T> {
    fn reserve(&mut self, capacity: usize) -> Result<(), Allocation> {
        self.reservations.fetch_add(1, SeqCst);
        if capacity.checked_mul(size_of::<T>()).ok_or(Allocation)? > self.capacity_bytes {
            return Err(Allocation);
        }
        self.values
            .try_reserve_exact(capacity.saturating_sub(self.values.len()))
            .map_err(|_| Allocation)
    }

    fn push(&mut self, item: T) -> Result<(), Allocation> {
        if self.values.len() >= self.values.capacity() {
            return Err(Allocation);
        }
        self.values.push(item);
        Ok(())
    }

    fn fill(&mut self, n: usize, value: T) -> Result<(), Allocation>
    where
        T: Copy,
    {
        let len = self.values.len().checked_add(n).ok_or(Allocation)?;
        if len > self.values.capacity() {
            return Err(Allocation);
        }
        self.values.resize(len, value);
        Ok(())
    }

    fn pop(&mut self) -> Option<T> {
        self.values.pop()
    }

    fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
    }
}

#[derive(Clone, Debug)]
pub enum Saved {
    Count(usize),
    Value(Value),
    Bytes(Vec<u8>),
    Binding(Extern),
}

#[derive(Default)]
pub struct Stream(pub Vec<Saved>);

impl SnapshotWriter for Stream {
    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        self.0.try_reserve(1).map_err(|_| Error::Allocation)?;
        let value = match record {
            Record::Count(v) => Saved::Count(v),
            Record::Value(v) => Saved::Value(v),
            Record::Binding(v) => Saved::Binding(v),
            Record::Bytes(src) => {
                let mut dst = Vec::new();
                dst.try_reserve_exact(src.len())
                    .map_err(|_| Error::Allocation)?;
                dst.extend_from_slice(src);
                Saved::Bytes(dst)
            }
        };
        self.0.push(value);
        Ok(())
    }
}

/// An example host policy limiting the logical bytes admitted by a codec.
pub struct Bounded<C> {
    pub codec: C,
    pub remaining: usize,
}

impl<C: SnapshotWriter> SnapshotWriter for Bounded<C> {
    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        self.remaining = self
            .remaining
            .checked_sub(record.width()?)
            .ok_or(Error::Host(HostError::Denied))?;
        self.codec.write(record)
    }
}

impl<C: SnapshotReader> SnapshotReader for Bounded<C> {
    fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
        let record = self.codec.read()?;
        if let Some(r) = record {
            self.remaining = self
                .remaining
                .checked_sub(r.width()?)
                .ok_or(Error::Host(HostError::Denied))?;
        }
        Ok(record)
    }
}

pub struct Reader<'a>(pub &'a [Saved]);

impl SnapshotReader for Reader<'_> {
    fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
        let Some((item, rest)) = self.0.split_first() else {
            return Ok(None);
        };
        self.0 = rest;
        Ok(Some(match item {
            Saved::Count(v) => Record::Count(*v),
            Saved::Value(v) => Record::Value(*v),
            Saved::Binding(v) => Record::Binding(*v),
            Saved::Bytes(v) => Record::Bytes(v),
        }))
    }
}

/// Compare outgoing records against the first stream without cloning its memories.
impl SnapshotWriter for Reader<'_> {
    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        if self.read()? != Some(record) {
            return Err(SnapshotError::Identity);
        }
        Ok(())
    }
}

/// Complete a prepaid task.
/// # Panics
/// Panics if the task suspends.
pub fn run<F>(task: F) -> F::Output
where
    F: Future + Send,
{
    match pin!(task).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("unexpected suspension"),
    }
}

/// Encode a module fixture.
/// # Panics
/// Panics on malformed source.
pub fn wat(source: &str) -> Vec<u8> {
    parse::<Wat>(&ParseBuffer::new(source).unwrap())
        .unwrap()
        .encode()
        .unwrap()
}
