//! Local, fallible Wasm test host with a scheduler-controlled fuel pump.
#![forbid(unsafe_code)]

use std::future::{Future, poll_fn};
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll, Waker};

use wast::Wat;
use wast::parser::{ParseBuffer, parse};
use willclimb::{
    Allocation, Binding, Buffer, Error, FuelLock, FuelPump, Host, HostError, PumpError, Record,
    Request, SnapshotError, SnapshotReader, SnapshotWriter, Storage, Value,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Damage {
    /// Initialize a new suffix with the first published cell.
    RepeatFirst,
    /// Cancel on the next policy read without changing any limit.
    CancelLimits,
    /// Stop on the indicated empty buffer and clear it on the next.
    CancelBuffer(usize),
    /// Refuse the next reservation without changing the extent.
    RefuseReserve,
    /// Exchange the first two rows on the next third append.
    SwapPrefix,
    /// Exchange the next such prefix after one intervening third append.
    SwapSecondPrefix,
    RotateAppend,
    /// Exchange two records in place before exposing a writable slice.
    SwapFirst,
    /// Exchange the final pair of rows when lending a writable slice.
    SwapLast,
    /// Undo the exchange on the next writable loan.
    SwapLastTwice,
    /// Exchange slots one and two on the next fourth append.
    SwapMiddle,
    OmitFourth,
    /// Exchange initialized rows on the second edit of one four-cell buffer.
    SwapOnReuse,
    /// Reverse a pair of appended rows before returning it to the caller.
    ReversePair,
    /// Acknowledge a clear followed by one append without replacing the old value.
    Replay,
    /// Retain the first of two rejected rows behind the visible prefix.
    SaveRejected,
    /// Hide the next append until a retry reveals it in place of the new row.
    HideAppend,
    /// Replace that row at its original location after its successor was bound.
    RestoreRejected,
    Omit,
    /// Return a suffix on the next mutable borrow.
    OmitFirst,
    /// Lose only the newest row on the next nonempty reservation.
    LoseLast,
    /// Reorder the newest published rows on the next reservation.
    SwapPair,
    /// Lose an extra row when removing a suffix from a two-row buffer.
    ExtraDrop,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum AppendStop {
    Vacancy,
    Write,
}

#[derive(Default)]
pub struct Faults {
    pub next: Option<Damage>,
    /// Move one append before the issued rows and hide it until the next edit.
    pub hide_leading_append: Option<&'static str>,
    hidden_first: Option<usize>,
    first_write: Option<usize>,
    /// Hide a discarded third row in one allocation until its next append.
    pub stale_third: bool,
    retained: Option<usize>,
    rejected: Option<usize>,
    /// Move a retained row over its replacement on the following append.
    pub late_replay: bool,
    /// Keep the next discarded rows to substitute after publication.
    pub capture: usize,
    revoked: [usize; 2],
    pub show_revoked: bool,
    /// Hide the first cell once on a read at this extent.
    pub suffix_read: Option<usize>,
    /// Refuse an append and discard its published prefix.
    pub erase_after: Option<usize>,
    /// Omit the last row on one read of a particular extent.
    pub short_once: Option<usize>,
    /// Hide the last row once on a mutable borrow at this extent.
    pub hide_last: Option<usize>,
    /// Cancel and refuse the next reservation. True selects replacement growth.
    pub reject_reserve: Option<(bool, Arc<AtomicBool>)>,
    /// Signal cancellation while returning an otherwise valid writable view.
    pub cancel_write: Option<(usize, Arc<AtomicBool>)>,
    /// Clear a stop on the next mutable loan.
    pub resume_write: Option<Arc<AtomicBool>>,
    /// Cancel on the selected read of an otherwise complete host view.
    pub cancel_read: Option<(usize, usize, Arc<AtomicBool>)>,
    /// Stop on the selected host cut before its retained prefix is read.
    pub cancel_truncate: Option<(usize, Arc<AtomicBool>)>,
    /// Signal cancellation after writing the complete suffix.
    pub cancel_fill: Option<Arc<AtomicBool>>,
    /// Clear stops on reads and vacancies. Stage growth unless testing refusal.
    pub resume_read: Option<Arc<AtomicBool>>,
    /// Cancel when the host receives the next reservation.
    pub cancel_reserve: Option<Arc<AtomicBool>>,
    /// Stop while exposing the prefix after the indicated reservation.
    pub cancel_reserved_read: Option<(usize, Arc<AtomicBool>)>,
    /// Interrupt the selected append before or during ownership transfer.
    pub cancel_append: Option<(usize, AppendStop, Arc<AtomicBool>)>,
    /// Expose equally long but offset views until this extent is written.
    pub shift_on_length: Option<usize>,
    /// Hide one row in both views after confirming an append to this length.
    pub short_after_read: Option<usize>,
    /// Hide one initialized element on the selected read of this extent.
    pub short_read: Option<(usize, usize)>,
    /// Discard the initialized prefix after this many nonempty reservations.
    pub clear_prefix: Option<usize>,
    /// Acknowledge one append without extending the readable extent.
    pub skip_after: Option<usize>,
    /// Silently omit the next append of the named row type.
    pub omit_row: Option<&'static str>,
    /// Fail one append after this many successes on this host.
    pub refuse_after: Option<usize>,
}

impl Faults {
    fn take(&mut self, damage: Damage) -> bool {
        self.next.take_if(|next| *next == damage).is_some()
    }
}

// Fast, fault-free test hosts never lock. A buffer shares only its own
// host's switches, even if a future resumes on another thread.
#[derive(Default)]
pub struct Tracking {
    /// Force replacement and unwind on retirement of this allocation.
    pub retire: AtomicUsize,
    /// Let the host clear a cancellation signal during buffer teardown.
    pub resume_drop: OnceLock<Arc<AtomicBool>>,
    pub cancel_drop: OnceLock<Arc<AtomicBool>>,
    reservations: AtomicUsize,
    faults: OnceLock<Mutex<Faults>>,
}

impl Tracking {
    const NEXT: usize = usize::MAX;

    pub fn interrupt_next_drop(&self) {
        self.retire.store(Self::NEXT, SeqCst);
    }

    fn active(&self) -> Option<MutexGuard<'_, Faults>> {
        Some(self.faults.get()?.lock().unwrap())
    }
}

pub struct Local {
    pub pump: FuelPump<Slot>,
    pub cancelled: Arc<AtomicBool>,
    pub calls: AtomicUsize,
    pub previous: Mutex<Option<willclimb::HostValue>>,
    pub tracking: Arc<Tracking>,
    pub capacity_bytes: usize,
}

impl Local {
    pub fn reservations(&self) -> usize {
        self.tracking.reservations.load(SeqCst)
    }

    /// # Panics
    /// Panics if another thread panicked while setting up a fault.
    pub fn faults(&self) -> MutexGuard<'_, Faults> {
        self.tracking
            .faults
            .get_or_init(Mutex::default)
            .lock()
            .unwrap()
    }
}

impl Default for Local {
    fn default() -> Self {
        Self {
            pump: FuelPump::new(),
            cancelled: Arc::default(),
            calls: AtomicUsize::new(0),
            previous: Mutex::default(),
            tracking: Arc::default(),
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
        if let Some(mut faults) = self.tracking.active()
            && let Some(Damage::CancelBuffer(left)) = faults.next
        {
            self.cancelled.store(left == 1, SeqCst);
            faults.next = left.checked_sub(1).map(Damage::CancelBuffer);
        }
        Slots {
            values: Vec::new(),
            tracking: Arc::clone(&self.tracking),
            capacity_bytes: self.capacity_bytes,
        }
    }

    fn limits(&self) -> Option<&willclimb::EmbeddingLimits> {
        if let Some(mut faults) = self.tracking.active()
            && faults.take(Damage::CancelLimits)
        {
            self.cancelled.store(true, SeqCst);
        }
        None
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

impl willclimb::module::CatalogHost for Local {
    const RETENTIONS: &'static willclimb::module::Retentions = {
        static IDS: willclimb::module::Retentions = willclimb::module::Retentions::new();
        &IDS
    };
}

impl Host for Local {
    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }

    async fn call<'r>(
        &self,
        key: u32,
        arguments: willclimb::Values<'_>,
        results: willclimb::Results<'r>,
    ) -> Result<willclimb::DirectReply<'r>, HostError> {
        match (
            key,
            arguments.raw().len(),
            arguments.get(0),
            results.arity(),
        ) {
            (1, 1, Some(input @ Value::Ref(_)), 1) => {
                let reply = self
                    .previous
                    .lock()
                    .unwrap()
                    .replace(input)
                    .unwrap_or(input);
                Ok(results.write([reply]))
            }
            (6 | 7, 0, None, 0) => {
                self.faults().shift_on_length = Some(if key == 6 { 1 } else { 2 });
                Ok(results.write([]))
            }
            (8, 0, None, 2) => {
                // A later read or the host's own cleanup erases the first stop.
                let values = [Value::I32(42), Value::I64(43)]
                    .into_iter()
                    .inspect(|value| {
                        self.calls.fetch_add(1, SeqCst);
                        self.cancelled.store(matches!(value, Value::I32(_)), SeqCst);
                    });
                let reply = results.write(values);
                self.cancelled.store(false, SeqCst);
                Ok(reply)
            }
            (3, 0, None, 2) => Ok(results.write([Value::I32(42)])),
            (4, 0, None, 2) => Ok(results.write([Value::I32(42), Value::I64(43), Value::I32(44)])),
            (5, 0, None, 2) => Ok(results.write([Value::I32(42), Value::I64(43)])),
            (1 | 2, 1, Some(Value::I32(input)), 1) => {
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
                Ok(results.write([Value::I32(input)]))
            }
            _ => Err(HostError::Denied),
        }
    }
}

pub struct Slot;

impl FuelLock for Slot {
    type Slot<S: Send> = Mutex<S>;

    fn occupied<S>(state: S) -> Mutex<S>
    where
        S: Send,
    {
        Mutex::new(state)
    }

    fn with<S, T>(slot: &Mutex<S>, edit: impl FnOnce(&mut S) -> T) -> T
    where
        S: Send,
    {
        edit(&mut slot.lock().unwrap())
    }
}

pub struct Slots<T> {
    values: Vec<T>,
    tracking: Arc<Tracking>,
    capacity_bytes: usize,
}

impl<T> Drop for Slots<T> {
    fn drop(&mut self) {
        if let Some(signal) = self.tracking.cancel_drop.get()
            && !self.values.is_empty()
        {
            signal.store(true, SeqCst);
        }
        if let Some(signal) = self.tracking.resume_drop.get() {
            signal.store(false, SeqCst);
        }
        let retire = self.tracking.retire.load(SeqCst);
        if retire == Tracking::NEXT || retire == self.values.as_ptr().addr() {
            self.tracking.retire.store(0, SeqCst);
            panic!("retiring host storage");
        }
    }
}

impl<T> AsRef<[T]> for Slots<T> {
    fn as_ref(&self) -> &[T] {
        let Some(mut faults) = self.tracking.active() else {
            return &self.values;
        };
        if let Some(signal) = &faults.resume_read {
            signal.store(false, SeqCst);
        }
        if let Some((count, stop)) = &faults.cancel_reserved_read
            && self.tracking.reservations.load(SeqCst) == *count
        {
            stop.store(true, SeqCst);
            faults.cancel_reserved_read = None;
        }
        if faults.revoked.contains(&self.values.as_ptr().addr()) {
            return if faults.show_revoked {
                &self.values[..1]
            } else {
                &self.values[1..]
            };
        }
        if faults.retained == Some(self.values.as_ptr().addr())
            || faults.rejected == Some(self.values.as_ptr().addr())
        {
            return self.values.split_last().unwrap().1;
        }
        if let Some((len, skip, signal)) = faults
            .cancel_read
            .take_if(|(n, _, _)| *n == self.values.len())
        {
            if let Some(remaining) = skip.checked_sub(1) {
                faults.cancel_read = Some((len, remaining, signal));
            } else {
                signal.store(true, SeqCst);
            }
        }
        if faults.hidden_first == Some(self.values.as_ptr().addr()) {
            return &self.values[1..];
        }
        if faults.suffix_read == Some(self.values.len()) {
            faults.suffix_read = None;
            return &self.values[1..];
        }
        let len = self.values.len();
        if faults.short_after_read == Some(len) {
            if faults.hide_last == Some(len) {
                faults.short_after_read = None;
                return &self.values[..len - 1];
            }
            faults.hide_last = Some(len);
        }
        if faults.short_once == Some(self.values.len()) {
            faults.short_once = None;
            return self.values.split_last().unwrap().1;
        }
        if let Some((target, skip)) = faults.short_read
            && target == len
        {
            faults.short_read = skip.checked_sub(1).map(|n| (len, n));
            if skip == 0 {
                return &self.values[..len - 1];
            }
        }
        if faults.shift_on_length == Some(self.values.len()) {
            return &self.values[..self.values.len() - 1];
        }
        &self.values
    }
}

impl<T> AsMut<[T]> for Slots<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let Some(mut faults) = self.tracking.active() else {
            return &mut self.values;
        };
        if let Some(signal) = faults.resume_write.take() {
            signal.store(false, SeqCst);
        }
        if let Some((_, signal)) = faults
            .cancel_write
            .take_if(|(n, _)| *n == self.values.len())
        {
            signal.store(true, SeqCst);
        }
        if faults.revoked.contains(&self.values.as_ptr().addr()) {
            return &mut self.values[1..];
        }
        if faults.retained == Some(self.values.as_ptr().addr()) && faults.late_replay {
            return self.values.split_last_mut().unwrap().1;
        }
        if faults.rejected == Some(self.values.as_ptr().addr()) {
            if self.values.len() == 5 && faults.take(Damage::RestoreRejected) {
                self.values.swap(2, 4);
                self.values.pop();
                faults.rejected = None;
            } else {
                return self.values.split_last_mut().unwrap().1;
            }
        }
        if self.values.len() == 4 && faults.next == Some(Damage::SwapOnReuse) {
            let address = self.values.as_ptr().addr();
            if faults.first_write == Some(address) {
                faults.first_write = None;
                faults.next = None;
                self.values.swap(0, 1);
            } else if faults.first_write.is_none() {
                faults.first_write = Some(address);
            }
        }
        if self.values.len() >= 2 && faults.take(Damage::SwapFirst) {
            self.values.swap(0, 1);
        }
        let count = self.values.len();
        if count >= 2 && faults.take(Damage::SwapLast) {
            self.values.swap(count - 2, count - 1);
        } else if count >= 2 && faults.take(Damage::SwapLastTwice) {
            self.values.swap(count - 2, count - 1);
            faults.next = Some(Damage::SwapLast);
        }
        // An in-place overwrite bypasses the faulty clear and append.
        if self.values.len() == 1 {
            faults.take(Damage::Replay);
        }
        if faults.shift_on_length == Some(self.values.len()) {
            faults.shift_on_length = None;
            return &mut self.values[1..];
        }
        if faults.hide_last == Some(self.values.len()) {
            faults.hide_last = None;
            return self.values.split_last_mut().unwrap().1;
        }
        if faults.hidden_first == Some(self.values.as_ptr().addr()) {
            faults.hidden_first = None;
            return &mut self.values[1..];
        }
        if faults.take(Damage::OmitFirst) {
            return &mut self.values[1..];
        }
        &mut self.values
    }
}

impl<T: Send + Sync> Buffer<T> for Slots<T> {
    fn reserve(&mut self, capacity: usize) -> Result<(), Allocation> {
        self.tracking.reservations.fetch_add(1, SeqCst);
        if let Some(mut faults) = self.tracking.active() {
            if faults.take(Damage::RefuseReserve) {
                return Err(Allocation);
            }
            if let Some(stop) = faults.cancel_reserve.take() {
                stop.store(true, SeqCst);
            }
            if let Some((_, signal)) = faults.reject_reserve.take() {
                signal.store(true, SeqCst);
                return Err(Allocation);
            }
            if self.values.len() >= 2 && faults.take(Damage::SwapPair) {
                let len = self.values.len();
                self.values.swap(len - 2, len - 1);
            }
            if !self.values.is_empty()
                && let Some(left) = faults.clear_prefix
            {
                faults.clear_prefix = left.checked_sub(1);
                if left == 0 {
                    self.values.clear();
                }
            }
            if !self.values.is_empty() && faults.take(Damage::LoseLast) {
                self.values.pop();
            }
        }
        if capacity.checked_mul(size_of::<T>()).ok_or(Allocation)? > self.capacity_bytes {
            return Err(Allocation);
        }
        self.values
            .try_reserve_exact(capacity.saturating_sub(self.values.len()))
            .map_err(|_| Allocation)
    }

    fn vacant(&mut self) -> Result<impl FnOnce(T), Allocation> {
        let mut signal = None;
        let (omit, retained) = if let Some(mut faults) = self.tracking.active() {
            if let Some(flag) = &faults.resume_read {
                flag.store(false, SeqCst);
            }
            if let Some((skip, stop, flag)) = faults.cancel_append.take() {
                if let Some(remaining) = skip.checked_sub(1) {
                    faults.cancel_append = Some((remaining, stop, flag));
                } else {
                    flag.store(stop == AppendStop::Vacancy, SeqCst);
                    signal = Some((stop, flag));
                }
            }
            if let Some(left) = faults.erase_after {
                faults.erase_after = left.checked_sub(1);
                if left == 0 {
                    self.values.clear();
                    return Err(Allocation);
                }
            }
            if let Some(left) = faults.refuse_after {
                faults.refuse_after = left.checked_sub(1);
                if left == 0 {
                    return Err(Allocation);
                }
            }
            (
                faults.next == Some(Damage::Omit),
                faults.retained == Some(self.values.as_ptr().addr()),
            )
        } else {
            (false, false)
        };
        if self.values.len() >= self.values.capacity() && !omit && !retained {
            return Err(Allocation);
        }
        Ok(move |item| {
            if let Some((stop, flag)) = signal {
                // Calling a writer after a cancelled vacancy would hide the stop.
                flag.store(stop == AppendStop::Write, SeqCst);
            }
            let Some(mut faults) = self.tracking.active() else {
                self.values.push(item);
                return;
            };
            if faults.rejected == Some(self.values.as_ptr().addr()) {
                self.values.insert(self.values.len() - 1, item);
                return;
            }
            if retained {
                if faults.late_replay {
                    if self.values.len() == 3 {
                        self.values.push(item);
                        self.values.swap(2, 3);
                        faults.retained = Some(self.values.as_ptr().addr());
                        return;
                    }
                    self.values.swap(2, 3);
                    self.values[3] = item;
                    faults.late_replay = false;
                }
                faults.retained = None;
                return;
            }
            if faults.take(Damage::HideAppend) {
                self.values.push(item);
                faults.retained = Some(self.values.as_ptr().addr());
                return;
            }
            if faults.omit_row == Some(std::any::type_name::<T>()) {
                faults.omit_row = None;
                if self.values.len() == 2 && faults.late_replay {
                    self.values.reserve(2);
                    self.values.push(item);
                    faults.retained = Some(self.values.as_ptr().addr());
                    faults.stale_third = true;
                }
                return;
            }
            if faults.take(Damage::Omit) {
                return;
            }
            if let Some(left) = faults.skip_after {
                faults.skip_after = left.checked_sub(1);
                if left == 0 {
                    return;
                }
            }
            if self.values.len() == 2 {
                if faults.take(Damage::SwapPrefix) {
                    self.values.swap(0, 1);
                } else if faults.take(Damage::SwapSecondPrefix) {
                    faults.next = Some(Damage::SwapPrefix);
                }
            }
            if self.values.len() == 3
                && self.values.capacity() == 4
                && size_of::<T>() == size_of::<usize>()
            {
                if faults.take(Damage::SwapMiddle) {
                    self.values.swap(1, 2);
                }
                if faults.take(Damage::OmitFourth) {
                    return;
                }
            }
            self.values.push(item);
            if faults.hide_leading_append == Some(std::any::type_name::<T>()) {
                faults.hide_leading_append = None;
                self.values.rotate_right(1);
                faults.hidden_first = Some(self.values.as_ptr().addr());
            }
            if faults.take(Damage::RotateAppend) {
                self.values.rotate_left(1);
            }
            if self.values.len() == 2 && faults.take(Damage::ReversePair) {
                self.values.reverse();
            }
        })
    }

    fn grow_vacant(
        &mut self,
        len: usize,
    ) -> Option<Result<willclimb::SuffixWriter<Self, T>, Allocation>>
    where
        T: Copy,
    {
        if self.tracking.retire.load(SeqCst) == self.values.as_ptr().addr() {
            return None;
        }
        if let Some(mut faults) = self.tracking.active() {
            if faults.resume_read.is_some() && faults.reject_reserve.is_none() {
                if let Some(signal) = faults.cancel_reserve.take() {
                    signal.store(true, SeqCst);
                }
                return None;
            }
            if matches!(faults.reject_reserve, Some((true, _))) {
                return None;
            }
        }
        if len < self.values.len() || self.reserve(len).is_err() {
            return Some(Err(Allocation));
        }
        Some(Ok(willclimb::SuffixWriter::new(
            |buffer: &mut Self, end, value| {
                let stale = buffer
                    .tracking
                    .active()
                    .is_some_and(|mut faults| faults.take(Damage::RepeatFirst));
                let seed = if stale { buffer.values[0] } else { value };
                buffer.values.resize(end, seed);
                if let Some(mut faults) = buffer.tracking.active()
                    && faults.hide_last == Some(end)
                {
                    faults.hide_last = None;
                    return buffer.values.split_last_mut().unwrap().1;
                }
                &mut buffer.values
            },
        )))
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
        if let Some(mut faults) = self.tracking.active()
            && let Some(signal) = faults.cancel_fill.take()
        {
            signal.store(true, SeqCst);
        }
        Ok(())
    }

    fn truncate(&mut self, len: usize) {
        if let Some(mut faults) = self.tracking.active() {
            if let Some((skip, stop)) = faults.cancel_truncate.take() {
                if let Some(left) = skip.checked_sub(1) {
                    faults.cancel_truncate = Some((left, stop));
                } else {
                    stop.store(true, SeqCst);
                }
            }
            if len == 0
                && self.values.len() == 1
                && let Some(index) = faults.capture.checked_sub(1)
            {
                self.values.reserve(1);
                faults.revoked[index] = self.values.as_ptr().addr();
                faults.capture = index;
                return;
            }
            if len == 2 && self.values.len() == 4 && faults.take(Damage::SaveRejected) {
                self.values.reserve(1);
                self.values.pop();
                faults.rejected = Some(self.values.as_ptr().addr());
                return;
            }
            if len == 2 && self.values.len() == 3 && std::mem::take(&mut faults.stale_third) {
                faults.retained = Some(self.values.as_ptr().addr());
                return;
            }
            if len == 0 && self.values.len() == 1 && faults.take(Damage::Replay) {
                faults.next = Some(Damage::Omit);
                return;
            }
            if self.values.len() == 2 && len == 1 && faults.take(Damage::ExtraDrop) {
                self.values.clear();
                return;
            }
        }
        self.values.truncate(len);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Saved {
    Count(usize),
    Value(Value),
    Bytes(Vec<u8>),
    Binding(Binding),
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
