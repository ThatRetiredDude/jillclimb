//! Fallible, in-memory storage supplied by the embedder.
#![no_std]
#![forbid(unsafe_code)]

/// An empty buffer requires no allocation. These operations must not perform I/O.
pub trait Storage: Sync {
    type Buffer<T: Send + Sync>: Buffer<T>;
    fn buffer<T>(&self) -> Self::Buffer<T>
    where
        T: Send + Sync;
    fn cancelled(&self) -> bool;

    /// Optional module and instance bounds for this embedding. Keep them
    /// stable over the store's lifetime. Restores use the receiving host.
    fn limits(&self) -> Option<&EmbeddingLimits> {
        None
    }
}

/// Exclusive, stable initialized elements. Only `reserve` and
/// `grow_vacant` may allocate. On
/// failure the previous contents and capacity must remain intact.
pub trait Buffer<T>: AsRef<[T]> + AsMut<[T]> + Send + Sync {
    /// Reserve an absolute element count. The host bounds allocator overhead.
    fn reserve(&mut self, capacity: usize) -> Result<(), Allocation>;
    /// Check capacity before transferring ownership. The returned
    /// operation appends without allocation. Dropping it changes nothing.
    fn vacant(&mut self) -> Result<impl FnOnce(T), Allocation>;

    /// Optionally prepare an atomic extension to an absolute length.
    /// Return `None` for staged growth. Neither `None` nor refusal may
    /// change the allocation or any initialized element. On success the
    /// engine checks the prefix before calling the writer. It must extend to the
    /// requested length without altering the prefix, allocating or failing,
    /// then lend the complete writable allocation. Even when the prefix
    /// is empty, its post-reservation view must start at the base of
    /// that allocation. Otherwise return `None`. The core sets the
    /// suffix to the guest initializer before issuing a written extent.
    fn grow_vacant(&mut self, _len: usize) -> Option<Result<SuffixWriter<Self, T>, Allocation>>
    where
        T: Copy,
    {
        None
    }

    fn push(&mut self, item: T) -> Result<(), Allocation> {
        self.vacant()?(item);
        Ok(())
    }
    fn fill(&mut self, n: usize, value: T) -> Result<(), Allocation>
    where
        T: Copy,
    {
        for _ in 0..n {
            self.push(value)?;
        }
        Ok(())
    }
    /// Remove only the initialized suffix. The engine selects the value itself.
    fn truncate(&mut self, len: usize);
}

/// A host supplies the initializer, never the buffer or the extent it
/// authorizes. Only the requesting buffer can receive the writer.
pub struct SuffixWriter<B: ?Sized, T>(fn(&mut B, usize, T) -> &mut [T]);

impl<B: ?Sized, T> SuffixWriter<B, T> {
    pub const fn new(writer: fn(&mut B, usize, T) -> &mut [T]) -> Self {
        Self(writer)
    }
}

/// The reservation and its writer share one exclusive buffer. The host
/// cannot redirect this borrow to a nested buffer of the same Rust type.
pub struct VacantSuffix<'a, B: ?Sized, T> {
    buffer: &'a mut B,
    end: usize,
    writer: SuffixWriter<B, T>,
}

impl<'a, B: Buffer<T> + ?Sized, T: Copy> VacantSuffix<'a, B, T> {
    pub fn request(buffer: &'a mut B, end: usize) -> Option<Result<Self, Allocation>> {
        Some(buffer.grow_vacant(end)?.map(|writer| Self {
            buffer,
            end,
            writer,
        }))
    }

    /// No writer runs if the reservation changed the published extent.
    pub fn fill(self, range: core::ops::Range<usize>, value: T) -> Option<()> {
        self.writer(range)?(value)?.valid().then_some(())
    }

    /// Keep the validated borrow exclusive through the final stop check.
    pub fn writer(
        self,
        range: core::ops::Range<usize>,
    ) -> Option<impl FnOnce(T) -> Option<WrittenExtent<'a, B, T>>> {
        if range.start > range.end || range.end != self.end {
            return None;
        }
        let prefix = self.buffer.as_ref();
        if prefix.len() != range.start {
            return None;
        }
        let base = prefix.as_ptr().addr();
        Some(move |value| {
            let buffer = self.buffer;
            let cells = (self.writer.0)(buffer, self.end, value);
            // Reservation may relocate the base. Its writer may not.
            if cells.len() != self.end || (self.end != 0 && cells.as_ptr().addr() != base) {
                return None;
            }
            // A host may reuse any initialized cell from the old prefix.
            // Only the initializer supplied to this grant can be published.
            cells.get_mut(range)?.fill_with(|| value);
            let allocation = core::ptr::from_ref(cells);
            Some(WrittenExtent { allocation, buffer })
        })
    }
}

/// Keep the original allocation borrowed through the shared validation.
/// The pointer retains both address and length and is never dereferenced.
pub struct WrittenExtent<'a, B: ?Sized, T> {
    buffer: &'a B,
    allocation: *const [T],
}

impl<B: Buffer<T> + ?Sized, T> WrittenExtent<'_, B, T> {
    pub fn valid(self) -> bool {
        core::ptr::eq(self.allocation, self.buffer.as_ref())
    }
}

/// Inclusive bounds in addition to Core validation and metered storage.
/// The default permits every representable size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmbeddingLimits {
    pub module_bytes: usize,
    pub types: usize,
    pub recursion_groups: usize,
    /// Number of edges from a subtype to its root.
    pub subtype_depth: usize,
    pub struct_fields: usize,
    pub functions: usize,
    pub imports: usize,
    pub exports: usize,
    pub globals: usize,
    pub tags: usize,
    pub function_bytes: usize,
    pub parameters: usize,
    pub results: usize,
    /// Includes parameters.
    pub locals: usize,
    pub fixed_array_elements: u32,
    pub tables: usize,
    pub memories: usize,
    pub data_segments: usize,
    /// Maximum declared minimum table size.
    pub table_minimum: u64,
    pub segment_elements: usize,
    pub declared_memory_pages: u64,
    /// Live pages per memory, including initial allocation and growth.
    pub memory_pages: usize,
    /// Live elements per table, including initial allocation and growth.
    pub table_elements: usize,
}

impl Default for EmbeddingLimits {
    fn default() -> Self {
        Self {
            module_bytes: usize::MAX,
            types: usize::MAX,
            recursion_groups: usize::MAX,
            subtype_depth: usize::MAX,
            struct_fields: usize::MAX,
            functions: usize::MAX,
            imports: usize::MAX,
            exports: usize::MAX,
            globals: usize::MAX,
            tags: usize::MAX,
            function_bytes: usize::MAX,
            parameters: usize::MAX,
            results: usize::MAX,
            locals: usize::MAX,
            fixed_array_elements: u32::MAX,
            tables: usize::MAX,
            memories: usize::MAX,
            data_segments: usize::MAX,
            table_minimum: u64::MAX,
            segment_elements: usize::MAX,
            declared_memory_pages: u64::MAX,
            memory_pages: usize::MAX,
            table_elements: usize::MAX,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppendError {
    Extent,
    Allocation,
}

/// Keep the first stop even if a subsequent host view clears it. The
/// acknowledged extent still determines which suffix needs rollback.
#[must_use]
pub struct AppendReceipt<E> {
    actual: usize,
    result: Result<(), Allocation>,
    pending: Result<(), E>,
}

impl<E: From<AppendError>> AppendReceipt<E> {
    pub fn inspect<T>(
        buffer: &impl Buffer<T>,
        result: Result<(), Allocation>,
        pending: Result<(), E>,
    ) -> Self {
        Self {
            actual: buffer.as_ref().len(),
            result,
            pending,
        }
    }

    pub fn acknowledge(
        self,
        length: &mut usize,
        next: usize,
        check: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let expected = if self.result.is_ok() { next } else { *length };
        if self.actual != expected {
            return Err(AppendError::Extent.into());
        }
        *length = expected;
        self.pending?;
        check()?;
        self.result.map_err(|_| AppendError::Allocation.into())
    }
}

/// Publish one initialized element within already metered capacity.
/// Calling a single-use writer does not prove the host extended its view.
pub fn append<T>(buffer: &mut impl Buffer<T>, capacity: usize, item: T) -> Result<(), AppendError> {
    let before = buffer.as_ref().len();
    append_one(buffer, capacity, before, item, || Ok(()))
}

/// Record storage already has a published prefix. Never let a second
/// host read select a rollback point before its end.
///
/// Check the requester between loans. The vacancy cannot receive its
/// payload until the issuing host has accepted both the extent and the loan.
pub fn try_append_at<T, E>(
    buffer: &mut impl Buffer<T>,
    capacity: usize,
    index: usize,
    item: T,
    check: impl Fn() -> Result<(), E>,
) -> Result<(), E>
where
    E: From<AppendError>,
{
    check()?;
    if buffer.as_ref().len() != index {
        return Err(AppendError::Extent.into());
    }
    check()?;
    append_one(buffer, capacity, index, item, check)
}

fn append_one<T, E>(
    buffer: &mut impl Buffer<T>,
    capacity: usize,
    before: usize,
    item: T,
    check: impl Fn() -> Result<(), E>,
) -> Result<(), E>
where
    E: From<AppendError>,
{
    let next = before
        .checked_add(1)
        .filter(|&n| n <= capacity)
        .ok_or(AppendError::Extent)?;
    let result = match buffer.vacant() {
        Ok(write) => {
            check()?;
            write(item);
            Ok(())
        }
        Err(error) => Err(error),
    };
    let receipt = AppendReceipt::inspect(buffer, result, check());
    let actual = receipt.actual;
    let mut length = before;
    let outcome = receipt.acknowledge(&mut length, next, check);
    if outcome.is_err() && actual > before {
        buffer.truncate(before);
    }
    outcome
}

/// A host may implement the two view traits independently. Compare them
/// at each writable borrow, so moving or growing storage stays valid.
pub fn writable<T>(
    buffer: &mut impl Buffer<T>,
    extent: core::ops::RangeInclusive<usize>,
) -> Option<&mut [T]> {
    prepare_write(buffer, extent)?()
}

/// Read the host extent, then let the caller check its payer before
/// requesting the mutable view. Dropping the probe requests no write.
pub fn prepare_write<'a, T>(
    buffer: &'a mut impl Buffer<T>,
    extent: core::ops::RangeInclusive<usize>,
) -> Option<impl FnOnce() -> Option<&'a mut [T]>>
where
    T: 'a,
{
    let items = buffer.as_ref();
    let (len, start) = (items.len(), items.as_ptr());
    if !extent.contains(&len) {
        return None;
    }
    Some(move || {
        let source = buffer;
        let target = source.as_mut();
        if len != target.len() || (len != 0 && target.as_ptr() != start) {
            return None;
        }
        Some(target)
    })
}
