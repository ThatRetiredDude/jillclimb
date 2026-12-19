//! Decode section order, lengths, and expressions before checking static semantics.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::mem::size_of;
use core::num::NonZeroU32;

use climb_byte_location::{AlignedLocation, Location};
use willclimb_decode::{Reader, Scanned};
use willclimb_storage::{AppendError, Buffer, Storage, try_append_at};
use willclimb_types::{
    Bounds, Composite, Control, Data, Element, Error, Export, Field, Func, Global, GlobalRoots,
    HeapType, Immediate, Import, Inheritance, Init, Item, Local, Memory, Mode, RefType,
    SegmentTarget, Span, Table, TableInit, Type, ValType, index, opcode as op, size,
};
use willclimb_view::View;

// Use one inventory for cache identity and for the corresponding
// reservations. Cached counts never determine which records are parsed.
macro_rules! sections {
    (@column $image:ident $host:ident types) => { &[] };
    (@column $image:ident $host:ident $row:ident $(=> $($location:ident).+)?) => {{
        let cells = $image.$row.slice($(&$image.$($location).+)?).ok_or(Error::Capacity)?;
        running($host)?;
        cells
    }};
    (@storage $record:ty) => { Indexed<H, $record> };
    (@storage $record:ty => $($location:ident).+) => { Column<H, $record> };
    (@finish $image:ident $row:ident) => { $image.$row.indexed()? };
    (@finish $image:ident $row:ident => $($location:ident).+) => { $image.$row.finish() };
    ($($name:ident: $record:ty $(=> $($location:ident).+)?),+ $(,)?) => {
        struct Sections<'h, H: Storage> {
            data_count: Option<u32>,
            invalid_header: bool,
            functions: usize,
            bodies: usize,
            roots: GlobalRoots,
            table_roots: GlobalRoots,
            element_roots: GlobalRoots,
            $($name: Rows<'h, H, $record>,)+
            header: Header,
        }

        impl<'h, H: Storage> Sections<'h, H> {
            fn new(meter: &Meter<'h, H, impl Funding>) -> Result<Self, Error> {
                Ok(Self {
                    $($name: Rows::new(meter)?,)+
                    header: Header::default(),
                    data_count: None,
                    invalid_header: false,
                    functions: 0,
                    bodies: 0,
                    roots: GlobalRoots::default(),
                    table_roots: GlobalRoots::default(),
                    element_roots: GlobalRoots::default(),
                })
            }

            fn finish(self, source: Array<'h, H, u8>) -> Result<Image<H>, Error> {
                if self.invalid_header {
                    return Err(Error::Invalid);
                }
                let bodies = self.funcs.location()?;
                let targets = self.controls.location()?;
                Ok(Image {
                    bodies,
                    names: self.exports.location()?,
                    links: Linkage { imports: self.imports.location()?, header: self.header },
                    bytes: {
                        running(source.host)?;
                        let bytes = Binary::seal(source.inner, source.capacity, targets)?;
                        running(source.host)?;
                        bytes
                    },
                    $($name: sections!(@finish self $name $(=> $($location).+)?),)+
                })
            }
        }

        /// The decoded rows have fixed extents, independent of what a
        /// subsequent host view happens to expose.
        pub struct Image<H: Storage> {
            bodies: AlignedLocation<Func>,
            names: AlignedLocation<Export>,
            links: Linkage,
            bytes: Binary<H::Buffer<u8>>,
            $($name: sections!(@storage $record $(=> $($location).+)?),)+
        }

        impl<H: Storage> Image<H> {
            fn intern(&mut self, host: &H) -> Result<Interning<'_>, Error> {
                running(host)?;
                let bytes = self.bytes.read().ok_or(Error::Capacity)?;
                running(host)?;
                let columns = View {
                    bytes,
                    $($name: sections!(@column self host $name $(=> $($location).+)?),)+
                    start: self.links.start(),
                };
                let types = self.types.intern(host)?;
                Ok(Interning { columns, types })
            }

            pub fn checked_view(&self) -> Option<View<'_>> {
                self.lend(|| false).ok()
            }

            pub fn admitted_view(
                &self,
                host: &H,
                mut peer: impl FnMut() -> bool,
            ) -> Result<View<'_>, ReadError> {
                self.lend(|| host.cancelled() || peer())
            }

            // Only standalone reflection has no payer. Each successful loan
            // can stop the request before the next host view resumes it.
            fn lend(&self, mut stopped: impl FnMut() -> bool) -> Result<View<'_>, ReadError> {
                let mut check = || {
                    if stopped() {
                        Err(ReadError::Cancelled)
                    } else {
                        Ok(())
                    }
                };
                check()?;
                let bytes = self.bytes.read().ok_or(ReadError::Extent)?;
                check()?;
                $(
                    let $name = self.$name.slice($(&self.$($location).+)?)
                        .ok_or(ReadError::Extent)?;
                    check()?;
                )+
                Ok(View {
                    bytes,
                    $($name,)+
                    start: self.links.start(),
                })
            }
        }

        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub struct Layout {
            $(pub $name: usize,)+
        }

        impl Layout {
            pub const fn from_view(view: &View<'_>) -> Self {
                Self { $($name: view.$name.len(),)+ }
            }

            /// Each record in any one section comes from at least one
            /// source byte. Local declarations keep their repeat count.
            pub const fn fits(&self, bytes: usize) -> bool {
                $(self.$name <= bytes)&&+
            }

            async fn reserve<H>(
                &self,
                sections: &mut Sections<'_, H>,
                meter: &mut Meter<'_, H, impl Funding>,
            ) -> Result<(), Error>
            where
                H: Storage,
            {
                $(if self.$name > 0 {
                    sections.$name.array.reserve(meter, self.$name).await?;
                })+
                Ok(())
            }
        }
    };
}

const MODULE_HEADER: [u8; 8] = *b"\0asm\x01\0\0\0";
const REC_GROUP: u8 = 0x4e;
const FINAL_SUBTYPE: u8 = 0x4f;
const OPEN_SUBTYPE: u8 = 0x50;
const ARRAY_TYPE: u8 = 0x5e;
const STRUCT_TYPE: u8 = 0x5f;
const FUNC_TYPE: u8 = 0x60;
const EXCEPTION_ATTRIBUTE: u8 = 0;
const TABLE_WITH_INIT: u8 = 0x40;
const TABLE_INIT_PREFIX: [u8; 2] = [TABLE_WITH_INIT, 0];
const ELEMENT_EXPRESSIONS: u32 = 0b100;
const ELEMENT_FUNCREF: u8 = 0;
const DEFAULT_SEGMENT_TARGET: u32 = 0;
const NO_PARENT: usize = usize::MAX;

// An unfinished catch has no successor yet. Duplicating its PC in
// padding would let a later loan silently revoke the patched link.
const VACANT_CONTROL: (usize, Control) = (usize::MAX, Control::VACANT);

sections!(
    funcs: Func => bodies,
    globals: Global,
    tables: Table,
    memories: Memory,
    tags: u32,
    imports: Import => links.imports,
    exports: Export => names,
    elements: Element,
    data: Data,
    types: Type,
    values: ValType,
    fields: Field,
    locals: Local,
    items: Init,
    controls: (usize, Control) => bytes.targets,
);

/// Reading declarations does not apply instance limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadError {
    Cancelled,
    Extent,
}

impl From<ReadError> for AdmissionError {
    fn from(value: ReadError) -> Self {
        match value {
            ReadError::Cancelled => Self::Cancelled,
            ReadError::Extent => Self::Extent,
        }
    }
}

/// Failures before a compiled module can enter a store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionError {
    Cancelled,
    Extent,
    Limit,
    InitialSize,
}

/// Per-parse limits. Bytes include the source, section indices, temporary
/// validation stacks and both allocations while growing an active buffer.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub work: usize,
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            work: usize::MAX,
            bytes: usize::MAX,
        }
    }
}

/// Guest-initiated parsing also needs credit from its owning store.
/// Work is incremental; scratch is the total peak including both buffers
/// during a resize. A zero peak requests no new reservation.
pub trait Funding: Send {
    /// Distinguish exhausted parser work from a storage limit in the owning store.
    fn work_exhausted(&mut self) {}

    fn fund(&mut self, work: usize, peak: usize) -> impl Future<Output = Result<(), Error>> + Send;
}

pub struct Meter<'a, H, F> {
    host: &'a H,
    funding: &'a mut F,
    available: &'a mut Limits,
    bytes: usize,
}

impl<'a, H, F> Meter<'a, H, F>
where
    H: Storage,
    F: Funding,
{
    pub const fn new(host: &'a H, available: &'a mut Limits, funding: &'a mut F) -> Self {
        Self {
            host,
            bytes: available.bytes,
            available,
            funding,
        }
    }
    pub const fn host(&self) -> &'a H {
        self.host
    }

    fn budget(&self) -> Budget {
        Budget(core::ptr::from_ref(self.available).addr())
    }

    pub async fn charge(&mut self, n: usize) -> Result<(), Error> {
        self.admit(n, 0).await
    }
    /// Close the credit stream before the module admits any host loans.
    pub async fn finish(mut self) -> Result<(), Error> {
        self.admit(0, 0).await?;
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
    async fn admit(&mut self, work: usize, peak: usize) -> Result<(), Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        let Some(remaining) = self.available.work.checked_sub(work) else {
            self.funding.work_exhausted();
            return Err(Error::Limit);
        };
        self.funding.fund(work, peak).await?;
        self.available.work = remaining;
        running(self.host)
    }
}

/// The original binary remains executable after validation. Only lend
/// the same storage to the validator, cache, inspector and instances.
pub struct Binary<B> {
    buffer: B,
    location: Location,
    // Branch PCs refer into this binary. Reuse the former length word
    // beside the host buffer, preserving alignment and its storage charge.
    targets: AlignedLocation<(usize, Control)>,
}

impl<B: AsRef<[u8]>> Binary<B> {
    pub fn seal(
        buffer: B,
        length: usize,
        targets: AlignedLocation<(usize, Control)>,
    ) -> Result<Self, Error> {
        let bytes = buffer.as_ref();
        if bytes.len() != length {
            return Err(Error::Capacity);
        }
        let location = Location::of(&buffer, bytes);
        Ok(Self {
            buffer,
            location,
            targets,
        })
    }

    pub fn read(&self) -> Option<&[u8]> {
        let bytes = self.buffer.as_ref();
        (Location::of(&self.buffer, bytes) == self.location).then_some(bytes)
    }
}

/// Charge the transient peaks of replacing a host allocation.
struct Array<'h, H: Storage, T: Send + Sync> {
    host: &'h H,
    inner: H::Buffer<T>,
    capacity: usize,
}

impl<'h, H, T> Array<'h, H, T>
where
    H: Storage,
    T: Send + Sync,
{
    const GROWTH_FACTOR: usize = 2;

    fn new(host: &'h H) -> Result<Self, Error> {
        running(host)?;
        let inner = host.buffer();
        running(host)?;
        Ok(Self {
            host,
            inner,
            capacity: 0,
        })
    }
    fn slice(&self) -> Result<&[T], Error> {
        running(self.host)?;
        let rows = self.inner.as_ref();
        running(self.host)?;
        Ok(rows)
    }
    fn edit(&mut self) -> Result<&mut [T], Error> {
        running(self.host)?;
        let lend = willclimb_storage::prepare_write(&mut self.inner, self.capacity..=self.capacity)
            .ok_or(Error::Capacity)?;
        running(self.host)?;
        let rows = lend().ok_or(Error::Capacity)?;
        running(self.host)?;
        Ok(rows)
    }
    async fn reserve(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        n: usize,
    ) -> Result<(), Error> {
        self.reserve_replacing(meter, n, self.capacity)
            .await?
            .commit();
        Ok(())
    }

    // The host can stop when lending the vacancy. Don't hand the writer
    // the source byte or declaration until the loan is checked.
    fn append(&mut self, index: usize, value: T) -> Result<(), Error> {
        let host = self.host;
        try_append_at(&mut self.inner, self.capacity, index, value, || {
            if host.cancelled() {
                return Err(AppendFailure::Cancelled);
            }
            Ok(())
        })
        .map_err(AppendFailure::error)
    }

    async fn reserve_replacing<'m>(
        &mut self,
        meter: &'m mut Meter<'_, H, impl Funding>,
        n: usize,
        previous: usize,
    ) -> Result<Resize<'m>, Error> {
        let bytes = n.checked_mul(size_of::<T>()).ok_or(Error::Capacity)?;
        let old = previous
            .checked_mul(size_of::<T>())
            .ok_or(Error::Capacity)?;
        let remaining = meter
            .available
            .bytes
            .checked_sub(bytes)
            .ok_or(Error::Limit)?;
        let peak = meter.bytes.checked_sub(remaining).ok_or(Error::Capacity)?;
        meter.admit(previous, peak).await?;
        let initialized = self.slice()?.len();
        self.inner.reserve(n).map_err(|_| Error::Allocation)?;
        if self.slice()?.len() != initialized {
            return Err(Error::Capacity);
        }
        self.capacity = n;
        Ok(Resize {
            available: &mut meter.available.bytes,
            remaining: remaining.checked_add(old).ok_or(Error::Capacity)?,
        })
    }
}

// Work and the transient peak have been funded. Keep the meter borrowed
// until installation so a rejected loan leaves the old extent charged.
#[must_use]
struct Resize<'a> {
    available: &'a mut usize,
    remaining: usize,
}

impl Resize<'_> {
    const fn commit(self) {
        *self.available = self.remaining;
    }
}

// Limits is nonempty and exclusively borrowed through the scratch lifetime.
// Its address stays unique even if the meter moves or hosts share an address.
#[derive(PartialEq)]
struct Budget(usize);

/// The host's append and reserve callbacks may run only on fresh storage
/// with no real rows. Transfer the published prefix after the last callback:
/// even a same-length permutation of earlier declarations would change code.
pub struct Rows<'h, H: Storage, T: Send + Sync> {
    budget: Budget,
    array: Array<'h, H, T>,
    len: usize,
}

impl<'h, H: Storage, T: Send + Sync + Copy> Rows<'h, H, T> {
    pub fn new(meter: &Meter<'h, H, impl Funding>) -> Result<Self, Error> {
        Ok(Self {
            budget: meter.budget(),
            array: Array::new(meter.host)?,
            len: 0,
        })
    }

    fn next(&self) -> Result<u32, Error> {
        index(self.len)
    }

    fn span(&self, r: &mut Reader<'_>) -> Result<Span, Error> {
        Ok(Span {
            start: self.len,
            len: r.length()?,
        })
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn slice(&self) -> Result<&[T], Error> {
        let cells = self.array.slice()?;
        if cells.len() != self.array.capacity {
            return Err(Error::Capacity);
        }
        cells.get(..self.len).ok_or(Error::Capacity)
    }

    pub fn pop(&mut self) -> Result<T, Error> {
        let (&last, prefix) = self.slice()?.split_last().ok_or(Error::Invalid)?;
        self.len = prefix.len();
        Ok(last)
    }

    pub const fn truncate(&mut self, n: usize) -> Result<(), Error> {
        if n > self.len {
            return Err(Error::Capacity);
        }
        self.len = n;
        Ok(())
    }

    pub fn edit(&mut self) -> Result<&mut [T], Error> {
        self.array
            .edit()?
            .get_mut(..self.len)
            .ok_or(Error::Capacity)
    }

    pub fn push(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        item: T,
    ) -> impl Future<Output = Result<(), Error>> {
        self.push_with(meter, item, move |_| Ok(item))
    }

    async fn push_with(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        padding: T,
        place: impl FnOnce(T) -> Result<T, Error>,
    ) -> Result<(), Error> {
        // Growth credits the old extent back to this same budget.
        if self.budget != meter.budget() {
            return Err(Error::Capacity);
        }
        meter.charge(1).await?;
        if self.len == self.array.capacity {
            let n = self
                .len
                .checked_mul(Array::<H, T>::GROWTH_FACTOR)
                .ok_or(Error::Capacity)?
                .max(1);
            let mut next = Array::new(self.array.host)?;
            let resize = next.reserve_replacing(meter, n, self.len).await?;
            let dest = Self::prepare(&mut next, padding)?;
            let old = self.array.slice()?;
            if old.len() != self.len {
                return Err(Error::Capacity);
            }
            for (out, &value) in dest.iter_mut().zip(old) {
                running(self.array.host)?;
                *out = value;
            }
            let target = dest.get_mut(self.len).ok_or(Error::Capacity)?;
            *target = place(*target)?;
            let displaced = core::mem::replace(&mut self.array, next);
            resize.commit();
            drop(displaced);
        } else {
            let dest = if self.is_empty() && self.array.slice()?.is_empty() {
                Self::prepare(&mut self.array, padding)?
            } else {
                self.array.edit()?
            };
            let target = dest.get_mut(self.len).ok_or(Error::Capacity)?;
            *target = place(*target)?;
        }
        self.len = self.len.checked_add(1).ok_or(Error::Capacity)?;
        Ok(())
    }

    // Padding is never an initialized declaration. In particular, the
    // decoder cannot patch a function or branch outside its logical prefix.
    fn prepare<'a>(array: &'a mut Array<'h, H, T>, seed: T) -> Result<&'a mut [T], Error> {
        for i in 0..array.capacity {
            array.append(i, seed)?;
        }
        array.edit()
    }

    fn location(&self) -> Result<AlignedLocation<T>, Error> {
        let cells = if self.is_empty() { &[] } else { self.slice()? };
        AlignedLocation::of(&self.array.inner, cells).ok_or(Error::Capacity)
    }

    fn indexed(self) -> Result<Indexed<H, T>, Error> {
        let location = self.location()?;
        let column = self.finish();
        let spare = column
            .extent
            .checked_sub(column.len)
            .ok_or(Error::Capacity)?;
        Ok(Indexed {
            inner: column.inner,
            location,
            len: index(column.len)?,
            spare: index(spare)?,
        })
    }

    /// Dropping scratch invokes host code. Observe that stop before
    /// another buffer destructor can clear it.
    pub fn release(self) -> Result<(), Error> {
        let host = self.array.host;
        running(host)?;
        drop(self);
        running(host)
    }

    fn finish(self) -> Column<H, T> {
        // Don't ask a host to truncate storage containing live records.
        Column {
            inner: self.array.inner,
            extent: if self.len == 0 {
                0
            } else {
                self.array.capacity
            },
            len: self.len,
        }
    }
}

impl<H: Storage, T: Send + Sync + Copy> Rows<'_, H, Option<T>> {
    /// The host receives only vacancies. Inspect the previous contents
    /// on the final writable loan and publish exactly one occupied cell.
    pub fn place(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        bind: impl FnOnce(Option<T>) -> Result<T, Error>,
    ) -> impl Future<Output = Result<(), Error>> {
        self.push_with(meter, None, move |previous| bind(previous).map(Some))
    }
}

// A shortened allocation can still have as many cells as the declared
// length. Check the full extent before taking any prefix, even for reads.
struct Column<H: Storage, T: Send + Sync> {
    inner: H::Buffer<T>,
    extent: usize,
    len: usize,
}

impl<H: Storage, T: Send + Sync + PartialEq> Column<H, T> {
    fn slice(&self, location: &AlignedLocation<T>) -> Option<&[T]> {
        checked(&self.inner, location, self.len, self.extent)
    }
}

// Indexed declarations have u32 lengths. Geometric capacity can exceed
// that bound, but its spare suffix cannot. Pair the compact extent with
// its typed location to preserve the retained charge on 64-bit hosts.
struct Indexed<H: Storage, T: Send + Sync> {
    inner: H::Buffer<T>,
    location: AlignedLocation<T>,
    len: u32,
    spare: u32,
}

impl<H: Storage, T: Send + Sync + PartialEq> Indexed<H, T> {
    fn extent(&self) -> Option<usize> {
        size(self.len).ok()?.checked_add(size(self.spare).ok()?)
    }

    fn slice(&self) -> Option<&[T]> {
        checked(
            &self.inner,
            &self.location,
            size(self.len).ok()?,
            self.extent()?,
        )
    }
}

impl<H: Storage> Indexed<H, Type> {
    fn intern(&mut self, host: &H) -> Result<&mut [Type], Error> {
        let expected = self.slice().ok_or(Error::Capacity)?.as_ptr();
        running(host)?;
        if self.len == 0 {
            return Ok(&mut []);
        }
        let extent = self.extent().ok_or(Error::Capacity)?;
        let cells = self.inner.as_mut();
        running(host)?;
        if cells.len() != extent || cells.as_ptr() != expected {
            return Err(Error::Capacity);
        }
        cells.get_mut(..size(self.len)?).ok_or(Error::Capacity)
    }
}

// Preserve the retained header's 24-byte storage charge on both
// pointer widths, including hosts with four-byte aligned buffers.
#[repr(align(8))]
struct Linkage {
    imports: AlignedLocation<Import>,
    header: Header,
}

impl Linkage {
    fn start(&self) -> Option<u32> {
        self.header.start.map(|index| !index.get())
    }
}

#[derive(Default)]
pub struct Header {
    // The import and code sections each fit in u32 bytes. Each import
    // needs at least four bytes and each body at least three, so even
    // together they cannot define a function at u32::MAX. Complement
    // the index to fit its optional value beside the import location.
    start: Option<NonZeroU32>,
    pub recursion_groups: u32,
    pub max_fixed_array: u32,
    pub max_body_bytes: u32,
}

/// Tag signatures and compressed local runs carry no ordinal. Keep
/// their source sections with the unfinished image until validation.
pub struct Parsed<'a, H: Storage> {
    image: Image<H>,
    source: &'a [&'a [u8]],
    tag_definitions: Span,
    bodies: Span,
}

impl<'a, H> Parsed<'a, H>
where
    H: Storage,
{
    pub async fn read(
        m: &mut Meter<'_, H, impl Funding>,
        parts: &'a [&'a [u8]],
        layout: &Layout,
    ) -> Result<Self, Error> {
        let host = m.host;
        let len = if let [bytes] = parts {
            bytes.len()
        } else {
            let mut total = 0usize;
            for part in parts {
                // Traversing empty pieces also costs work.
                m.charge(1).await?;
                total = total.checked_add(part.len()).ok_or(Error::Capacity)?;
            }
            total
        };
        check_extent(host, len)?;
        if !layout.fits(len) {
            return Err(Error::Capacity);
        }
        m.charge(len).await?;
        let mut source = Array::new(host)?;
        let mut sections = Sections::new(m)?;
        if !parts
            .iter()
            .flat_map(|part| part.iter())
            .take(MODULE_HEADER.len())
            .eq(MODULE_HEADER.iter())
        {
            return Err(Error::Malformed);
        }
        source.reserve(m, len).await?;
        layout.reserve(&mut sections, m).await?;
        let mut indices = 0..len;
        for &part in parts {
            if part.is_empty() {
                running(host)?;
            }
            for &b in part {
                m.charge(1).await?;
                source.append(indices.next().ok_or(Error::Capacity)?, b)?;
            }
        }
        running(host)?;
        let bytes = match parts {
            [bytes] => *bytes,
            _ => matching(host, parts, source.slice()?)?,
        };
        let mut r = Reader::at(bytes, MODULE_HEADER.len())?;
        let mut limits = LimitStatus::Accepted;
        let mut tag_definitions = Span { start: 0, len: 0 };
        let mut bodies = Span { start: 0, len: 0 };
        let mut last = Section::Custom;
        while !r.done() {
            let section = Section::read(&mut r)?;
            let mut s = r.section()?;
            if section == Section::Custom {
                s.name()?;
                continue;
            }
            if section <= last {
                return Err(Error::Malformed);
            }
            last = section;
            if section == Section::Start {
                sections.header.start = NonZeroU32::new(!s.u32()?);
                sections.invalid_header |= sections.header.start.is_none();
            } else if section == Section::DataCount {
                sections.data_count = Some(s.u32()?);
            } else {
                let count = s.length()?;
                if section == Section::Tag {
                    tag_definitions = Span {
                        start: s.position(),
                        len: s.remaining().len(),
                    };
                }
                if section == Section::Type {
                    sections.header.recursion_groups = index(count)?;
                }
                if section == Section::Function {
                    sections.functions = count;
                }
                if section == Section::Code {
                    sections.bodies = count;
                    bodies = Span {
                        start: s.position(),
                        len: s.remaining().len(),
                    };
                }
                for i in 0..count {
                    sections.entry(m, &mut s, section, i, &mut limits).await?;
                }
            }
            if !s.done() {
                return Err(Error::Malformed);
            }
        }
        if sections.functions != sections.bodies
            || sections
                .data_count
                .is_some_and(|n| size(n) != Ok(sections.data.len))
        {
            return Err(Error::Malformed);
        }
        match limits {
            LimitStatus::Accepted => Ok(Self {
                image: sections.finish(source)?,
                source: parts,
                tag_definitions,
                bodies,
            }),
            LimitStatus::Rejected => Err(Error::Invalid),
        }
    }

    pub fn intern(&mut self, host: &H) -> Result<(Interning<'_>, Reader<'_>), Error> {
        let intern = self.image.intern(host)?;
        let source = matching(host, self.source, intern.columns.bytes)?;
        let bytes = source.get(..self.bodies.end()?).ok_or(Error::Capacity)?;
        let bodies = Reader::at(bytes, self.bodies.start).map_err(|_| Error::Capacity)?;
        let view = intern.view();
        check_directory(host, &view)?;
        // Check the entire borrowed directory before interpreting a
        // global.get. A moved definition can otherwise appear to refer
        // to itself before validation reaches the first inverted pair.
        let mut previous_init = 0;
        for global in view.globals {
            running(host)?;
            if let Some(init) = global.init() {
                if init.pc() <= previous_init {
                    return Err(Error::Capacity);
                }
                previous_init = init.pc();
            }
        }
        if view.tags.is_empty() {
            return Ok((intern, bodies));
        }
        // Appending definitions can also exchange earlier imports.
        let mut tags = willclimb_types::indexed(view.tags);
        for import in view.imports {
            if host.cancelled() {
                return Err(Error::Cancelled);
            }
            if let Item::Tag(slot) = import.item {
                let (at, &tag) = tags.next().ok_or(Error::Capacity)?;
                let mut r = Reader::at(source, import.name.end()?)?;
                if size(slot)? != at
                    || !matches!(ExternalKind::read(&mut r), Ok(ExternalKind::Tag))
                    || tag_type(&mut r) != Ok(tag)
                {
                    return Err(Error::Capacity);
                }
            }
        }
        let tags_source = source
            .get(self.tag_definitions.start..self.tag_definitions.end()?)
            .ok_or(Error::Capacity)?;
        let mut r = Reader::new(tags_source);
        for (_, &tag) in tags {
            if host.cancelled() {
                return Err(Error::Cancelled);
            }
            if tag_type(&mut r) != Ok(tag) {
                return Err(Error::Capacity);
            }
        }
        if !r.done() {
            return Err(Error::Capacity);
        }
        Ok((intern, bodies))
    }

    pub fn finish(self) -> Image<H> {
        self.image
    }
}

impl<H: Storage> Image<H> {
    pub const fn header(&self) -> &Header {
        &self.links.header
    }
}

/// Type comparisons and updates use the same loan. Only derived facts may
/// change, and the caller cannot edit them while inspecting the declarations.
pub struct Interning<'a> {
    columns: View<'a>,
    types: &'a mut [Type],
}

impl Interning<'_> {
    pub const fn view(&self) -> View<'_> {
        View {
            types: self.types,
            ..self.columns
        }
    }

    pub fn depth(&mut self, i: usize, depth: u32) -> Result<(), Error> {
        self.types.get_mut(i).ok_or(Error::Capacity)?.depth = depth;
        Ok(())
    }

    pub fn equivalent(&mut self, i: usize, earlier: usize) -> Result<(), Error> {
        self.types.get_mut(i).ok_or(Error::Capacity)?.canonical = index(earlier)?;
        Ok(())
    }
}

impl<H: Storage> Sections<'_, H> {
    async fn entry(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        section: Section,
        i: usize,
        limits: &mut LimitStatus,
    ) -> Result<(), Error> {
        match section {
            Section::Type => self.group(m, r).await,
            Section::Import => {
                let module = r.name()?;
                let name = r.name()?;
                let item = match ExternalKind::read(r)? {
                    ExternalKind::Function => {
                        let i = self.funcs.next()?;
                        self.function(m, r).await?;
                        Item::Func(i)
                    }
                    ExternalKind::Table => {
                        let i = self.tables.next()?;
                        self.table(m, r, Origin::Imported, limits).await?;
                        Item::Table(i)
                    }
                    ExternalKind::Memory => {
                        let i = self.memories.next()?;
                        self.memory(m, r, limits).await?;
                        Item::Memory(i)
                    }
                    ExternalKind::Global => {
                        let i = self.globals.next()?;
                        self.global(m, r, Origin::Imported).await?;
                        Item::Global(i)
                    }
                    ExternalKind::Tag => {
                        let i = self.tags.next()?;
                        self.tag(m, r).await?;
                        Item::Tag(i)
                    }
                };
                match limits {
                    LimitStatus::Accepted => {
                        self.imports.push(m, Import { module, name, item }).await
                    }
                    LimitStatus::Rejected => Ok(()),
                }
            }
            Section::Function => self.function(m, r).await,
            Section::Table => self.table(m, r, Origin::Defined, limits).await,
            Section::Memory => self.memory(m, r, limits).await,
            Section::Global => self.global(m, r, Origin::Defined).await,
            Section::Export => {
                let name = r.name()?;
                let kind = ExternalKind::read(r)?;
                let idx = r.u32()?;
                let item = match kind {
                    ExternalKind::Function => {
                        self.declare(idx)?;
                        Item::Func(idx)
                    }
                    ExternalKind::Table => {
                        if let Some(table) = self.tables.edit()?.get_mut(size(idx)?) {
                            table.expose(self.exports.len)?;
                        }
                        Item::Table(idx)
                    }
                    ExternalKind::Memory => {
                        if let Some(memory) = self.memories.edit()?.get_mut(size(idx)?) {
                            memory.expose(idx, self.exports.len)?;
                        }
                        Item::Memory(idx)
                    }
                    ExternalKind::Global => {
                        if let Some(global) = self.globals.edit()?.get_mut(size(idx)?) {
                            global.expose(self.exports.len)?;
                        }
                        Item::Global(idx)
                    }
                    ExternalKind::Tag => Item::Tag(idx),
                };
                self.exports.push(m, Export { name, item }).await
            }
            Section::Element => self.element(m, r).await,
            Section::Code => self.body(m, r, i).await,
            Section::Data => {
                let encoding = ModeEncoding::decode(r.u32()?)?;
                if encoding == ModeEncoding::Declarative {
                    return Err(Error::Malformed);
                }
                let mode = self.mode(m, r, encoding).await?;
                self.data
                    .push(
                        m,
                        Data {
                            mode,
                            bytes: r.string()?,
                        },
                    )
                    .await
            }
            Section::Tag => self.tag(m, r).await,
            Section::Custom | Section::Start | Section::DataCount => Err(Error::Malformed),
        }
    }

    async fn group(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        let group = if r.peek()? == REC_GROUP {
            r.byte()?;
            self.types.span(r)?
        } else {
            Span {
                start: self.types.len,
                len: 1,
            }
        };
        let begin = r.position();
        for _ in 0..group.len {
            let mut final_ = true;
            let mut supertype = None;
            if matches!(r.peek()?, FINAL_SUBTYPE | OPEN_SUBTYPE) {
                final_ = r.byte()? == FINAL_SUBTYPE;
                for _ in 0..r.length()? {
                    if supertype.replace(r.u32()?).is_some() {
                        self.invalid_header = true;
                    }
                }
            }
            let form = r.byte()?;
            let members = r.position();
            let kind = match form {
                FUNC_TYPE => Composite::Func {
                    params: self.values(m, r).await?,
                    results: self.values(m, r).await?,
                },
                STRUCT_TYPE => {
                    let span = self.fields.span(r)?;
                    for _ in 0..span.len {
                        self.fields.push(m, r.field()?).await?;
                    }
                    Composite::Struct(span)
                }
                ARRAY_TYPE => Composite::Array(r.field()?),
                _ => return Err(Error::Malformed),
            };
            let canonical = self.types.next()?;
            self.types
                .push(
                    m,
                    Type {
                        inheritance: Inheritance::new(final_, supertype),
                        group,
                        kind,
                        canonical,
                        members,
                        depth: 1,
                        group_bytes: NonZeroU32::new(index(
                            r.position().checked_sub(begin).ok_or(Error::Capacity)?,
                        )?)
                        .ok_or(Error::Capacity)?,
                    },
                )
                .await?;
        }
        Ok(())
    }
    async fn values(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<Span, Error> {
        let span = self.values.span(r)?;
        for _ in 0..span.len {
            self.values.push(m, r.valtype()?).await?;
        }
        Ok(span)
    }
    async fn tag(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        self.tags.push(m, tag_type(r)?).await
    }
    async fn global(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        origin: Origin,
    ) -> Result<(), Error> {
        let ty = r.valtype()?;
        let mutable = r.flag()?;
        let global = match origin {
            Origin::Imported => Global::imported(self.globals.next()?, ty, mutable)?,
            Origin::Defined => {
                let pc = self.expr(m, r, Expression::Global).await?;
                Global::defined(ty, mutable, pc, &self.roots)?
            }
        };
        self.globals.push(m, global).await
    }
    async fn memory(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        limits: &mut LimitStatus,
    ) -> Result<(), Error> {
        if let Some(bounds) = limits.record(r.memory_bounds())? {
            let memory = Memory::new(index(self.memories.len())?, bounds);
            self.memories.push(m, memory).await?;
        }
        Ok(())
    }

    async fn table(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        origin: Origin,
        limits: &mut LimitStatus,
    ) -> Result<(), Error> {
        let explicit = origin == Origin::Defined && r.peek()? == TABLE_WITH_INIT;
        if explicit && r.fixed()? != TABLE_INIT_PREFIX {
            return Err(Error::Malformed);
        }
        let offset = r.position();
        let ty = r.reftype()?;
        let bounds = limits.record(r.table_bounds())?;
        let init = if explicit {
            TableInit::Expr(self.expr(m, r, Expression::Table).await?)
        } else if origin == Origin::Defined {
            TableInit::Null(offset)
        } else {
            TableInit::Import(offset)
        };
        if let Some(bounds) = bounds {
            self.tables.push(m, Table::new(ty, bounds, init)).await?;
        }
        Ok(())
    }
    async fn function(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        // Export and body sections update a function after its slot is
        // checked. Never pad a loan with a second copy of that slot.
        const VACANT: usize = usize::MAX;
        let slot = self.funcs.len();
        let ty = r.u32()?;
        self.funcs
            .push_with(m, Func::new(VACANT, ty), move |_| Ok(Func::new(slot, ty)))
            .await
    }
    async fn body(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        i: usize,
    ) -> Result<(), Error> {
        let mut s = r.section()?;
        self.header.max_body_bytes = self.header.max_body_bytes.max(index(s.remaining().len())?);
        let locals = self.locals.span(&mut s)?;
        let mut total = 0u32;
        for _ in 0..locals.len {
            let count = s.u32()?;
            total = total.checked_add(count).ok_or(Error::Malformed)?;
            self.locals
                .push(
                    m,
                    Local {
                        count,
                        ty: s.valtype()?,
                    },
                )
                .await?;
        }
        let body = self.expr(m, &mut s, Expression::FunctionBody).await?;
        if !s.done() {
            return Err(Error::Malformed);
        }
        let idx = self
            .funcs
            .len
            .checked_sub(self.functions)
            .and_then(|x| x.checked_add(i))
            .ok_or(Error::Malformed)?;
        let func = self.funcs.edit()?.get_mut(idx).ok_or(Error::Malformed)?;
        func.define(idx, body, locals)
    }
    fn declare(&mut self, idx: u32) -> Result<(), Error> {
        // An unknown function index is a validation error. Finish decoding
        // first so a malformed module is never mistaken for an invalid one.
        let slot = size(idx)?;
        if let Some(f) = self.funcs.edit()?.get_mut(slot) {
            f.declare(slot)?;
        }
        Ok(())
    }
    async fn mode(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        encoding: ModeEncoding,
    ) -> Result<Mode, Error> {
        let index = match encoding {
            ModeEncoding::Passive => return Ok(Mode::Passive),
            ModeEncoding::Declarative => return Ok(Mode::Declarative),
            ModeEncoding::ActiveDefault => DEFAULT_SEGMENT_TARGET,
            ModeEncoding::ActiveIndexed => r.u32()?,
        };
        // Segment sections follow the global declarations. Reuse the
        // completed accumulator and capture this expression's inputs.
        let offset = self.expr(m, r, Expression::Global).await?;
        Ok(Mode::Active(SegmentTarget::new(index, offset, &self.roots)))
    }
    async fn element(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        // Only the expression bit is independent of the mode. Leave any
        // reserved bits in place so the mode decoder rejects them.
        let offset = r.position();
        let flags = r.u32()?;
        let expressions = flags & ELEMENT_EXPRESSIONS != 0;
        let encoding = ModeEncoding::decode(flags & !ELEMENT_EXPRESSIONS)?;
        let mode = self.mode(m, r, encoding).await?;
        let implicit_type = encoding == ModeEncoding::ActiveDefault;
        let ty = if expressions && !implicit_type {
            r.reftype()?
        } else {
            if !implicit_type && r.byte()? != ELEMENT_FUNCREF {
                return Err(Error::Malformed);
            }
            RefType {
                nullable: expressions,
                heap: HeapType::Func,
            }
        };
        let items = self.items.span(r)?;
        for _ in 0..items.len {
            let item = if expressions {
                let offset = self.expr(m, r, Expression::Element).await?;
                Init::expression(offset, &self.roots, &self.table_roots, &self.element_roots)?
            } else {
                let offset = r.position();
                let index = r.u32()?;
                self.declare(index)?;
                Init::function(offset, index)
            };
            self.items.push(m, item).await?;
        }
        self.elements
            .push(m, Element::new(ty, mode, offset, items))
            .await
    }

    async fn expr(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        kind: Expression,
    ) -> Result<usize, Error> {
        let start = r.position();
        let bytes = r.remaining();
        // Only single-byte instructions within this expression open control records.
        let opener = |pc: usize| {
            bytes
                .get(pc.checked_sub(start)?)
                .copied()
                .and_then(op::single)
        };
        // Each unfinished control record links to its parent index. On
        // close, replace the index with the matching end's byte offset.
        let mut top = NO_PARENT;
        loop {
            m.charge(1).await?;
            let pc = r.position();
            let instr = match r.scan()? {
                Scanned::Memory => continue,
                Scanned::Other(instr) => instr,
            };
            // Every function that names a data segment needs the early count,
            // even if the code is unreachable or the data section is absent.
            if kind == Expression::FunctionBody
                && self.data_count.is_none()
                && matches!(
                    instr.op,
                    op::MEMORY_INIT | op::DATA_DROP | op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA
                )
            {
                return Err(Error::Malformed);
            }
            match instr.op {
                op::ARRAY_NEW_FIXED => {
                    if let Immediate::Pair(_, n) = instr.arg {
                        self.header.max_fixed_array = self.header.max_fixed_array.max(n);
                    }
                }
                op::BLOCK
                | op::LOOP
                | op::IF
                | op::TRY
                | op::CATCH
                | op::CATCH_ALL
                | op::TRY_TABLE => {
                    // Legacy catches form a forward chain for exception lookup.
                    // Each catch also links back to its predecessor until end.
                    if matches!(instr.op, op::CATCH | op::CATCH_ALL) {
                        let (begin, ctrl) =
                            self.controls.edit()?.get_mut(top).ok_or(Error::Malformed)?;
                        let mut link = ctrl.edit(top)?;
                        if !matches!(opener(*begin), Some(op::TRY | op::CATCH)) {
                            return Err(Error::Malformed);
                        }
                        link.alternate(pc)?;
                    }
                    let i = self.controls.len;
                    let control = Control::open(i, top)?;
                    self.controls
                        .push_with(m, VACANT_CONTROL, |old| {
                            if old != VACANT_CONTROL {
                                return Err(Error::Capacity);
                            }
                            Ok((pc, control))
                        })
                        .await?;
                    top = i;
                }
                op::ELSE => {
                    let (begin, ctrl) =
                        self.controls.edit()?.get_mut(top).ok_or(Error::Malformed)?;
                    let mut link = ctrl.edit(top)?;
                    if opener(*begin) != Some(op::IF) {
                        return Err(Error::Malformed);
                    }
                    link.alternate(pc)?;
                }
                op::DELEGATE => {
                    let (begin, ctrl) =
                        self.controls.edit()?.get_mut(top).ok_or(Error::Malformed)?;
                    let mut link = ctrl.edit(top)?;
                    if opener(*begin) != Some(op::TRY) {
                        return Err(Error::Malformed);
                    }
                    link.alternate(pc)?;
                    // The delegate and its immediate together terminate the try.
                    top = link.close(r.position().checked_sub(1).ok_or(Error::Malformed)?);
                }
                op::END => {
                    if top == NO_PARENT {
                        return Ok(start);
                    }
                    loop {
                        let (begin, ctrl) =
                            self.controls.edit()?.get_mut(top).ok_or(Error::Capacity)?;
                        top = ctrl.edit(top)?.close(pc);
                        if !matches!(opener(*begin), Some(op::CATCH | op::CATCH_ALL)) {
                            break;
                        }
                        m.charge(1).await?;
                    }
                }
                op::REF_FUNC if kind != Expression::FunctionBody => {
                    if let Immediate::U32(i) = instr.arg {
                        self.declare(i)?;
                    }
                }
                _ => {}
            }
            let roots = match kind {
                Expression::Global => &mut self.roots,
                Expression::Table => &mut self.table_roots,
                Expression::Element => &mut self.element_roots,
                Expression::FunctionBody => continue,
            };
            let globals = if instr.op == op::GLOBAL_GET {
                self.globals.slice()?
            } else {
                &[]
            };
            roots.instruction(&instr, globals, start, pc)?;
        }
    }
}

/// A complete encoding with impossible bounds is a validation failure.
/// Finish the syntax pass, but never release its incomplete section index.
enum LimitStatus {
    Accepted,
    Rejected,
}

impl LimitStatus {
    fn record<K>(&mut self, decoded: Result<Bounds<K>, Error>) -> Result<Option<Bounds<K>>, Error> {
        match decoded {
            Ok(bounds) => Ok(Some(bounds)),
            Err(Error::Invalid) => {
                *self = Self::Rejected;
                Ok(None)
            }
            Err(
                error @ (Error::Malformed
                | Error::Disallowed
                | Error::Capacity
                | Error::Allocation
                | Error::Limit
                | Error::Cancelled),
            ) => Err(error),
        }
    }
}

/// Declaration order is the required module order, not the binary ID order:
/// tag precedes global, and data count precedes code. Custom sections may repeat
/// anywhere and do not advance the order.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Section {
    Custom,
    Type,
    Import,
    Function,
    Table,
    Memory,
    Tag,
    Global,
    Export,
    Start,
    Element,
    DataCount,
    Code,
    Data,
}

impl Section {
    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        match r.byte()? {
            0 => Ok(Self::Custom),
            1 => Ok(Self::Type),
            2 => Ok(Self::Import),
            3 => Ok(Self::Function),
            4 => Ok(Self::Table),
            5 => Ok(Self::Memory),
            6 => Ok(Self::Global),
            7 => Ok(Self::Export),
            8 => Ok(Self::Start),
            9 => Ok(Self::Element),
            10 => Ok(Self::Code),
            11 => Ok(Self::Data),
            12 => Ok(Self::DataCount),
            13 => Ok(Self::Tag),
            _ => Err(Error::Malformed),
        }
    }
}

enum ExternalKind {
    Function,
    Table,
    Memory,
    Global,
    Tag,
}

impl ExternalKind {
    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        match r.byte()? {
            0 => Ok(Self::Function),
            1 => Ok(Self::Table),
            2 => Ok(Self::Memory),
            3 => Ok(Self::Global),
            4 => Ok(Self::Tag),
            _ => Err(Error::Malformed),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ModeEncoding {
    ActiveDefault,
    Passive,
    ActiveIndexed,
    Declarative,
}

impl ModeEncoding {
    const fn decode(flags: u32) -> Result<Self, Error> {
        match flags {
            0 => Ok(Self::ActiveDefault),
            1 => Ok(Self::Passive),
            2 => Ok(Self::ActiveIndexed),
            3 => Ok(Self::Declarative),
            _ => Err(Error::Malformed),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Origin {
    Imported,
    Defined,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Expression {
    Table,
    Element,
    Global,
    FunctionBody,
}

enum AppendFailure {
    Storage(AppendError),
    Cancelled,
}

impl AppendFailure {
    const fn error(self) -> Error {
        match self {
            Self::Storage(AppendError::Extent) => Error::Capacity,
            Self::Storage(AppendError::Allocation) => Error::Allocation,
            Self::Cancelled => Error::Cancelled,
        }
    }
}

impl From<AppendError> for AppendFailure {
    fn from(error: AppendError) -> Self {
        Self::Storage(error)
    }
}

// Links carry their location in the header, other columns inline.
// Check the actual loan in both cases. The host must preserve its contents.
fn checked<'a, T>(
    buffer: &'a impl AsRef<[T]>,
    location: &AlignedLocation<T>,
    len: usize,
    extent: usize,
) -> Option<&'a [T]>
where
    T: PartialEq,
{
    let cells = buffer.as_ref();
    if cells.len() != extent || AlignedLocation::of(buffer, cells)? != *location {
        return None;
    }
    cells.get(..len)
}

fn running(host: &impl Storage) -> Result<(), Error> {
    if host.cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn tag_type(r: &mut Reader<'_>) -> Result<u32, Error> {
    if r.byte()? != EXCEPTION_ATTRIBUTE {
        return Err(Error::Malformed);
    }
    r.u32()
}

/// A policy callback must neither clear an observed stop nor hide a new one.
pub fn check_extent(host: &impl Storage, len: usize) -> Result<(), Error> {
    running(host)?;
    let denied = host.limits().is_some_and(|limit| len > limit.module_bytes);
    running(host)?;
    if denied {
        return Err(Error::Disallowed);
    }
    Ok(())
}

/// A writer can exchange bytes without changing the extent. Check the
/// actual loan before decoding or validating any declaration from it.
fn matching<'b>(host: &impl Storage, parts: &[&[u8]], stored: &'b [u8]) -> Result<&'b [u8], Error> {
    const CHECKPOINT_BYTES: usize = 256;
    let mut rest = stored;
    for part in parts {
        if part.is_empty() {
            running(host)?;
        }
        for chunk in part.chunks(CHECKPOINT_BYTES) {
            running(host)?;
            let (head, tail) = rest.split_at_checked(chunk.len()).ok_or(Error::Capacity)?;
            if head != chunk {
                return Err(Error::Capacity);
            }
            rest = tail;
        }
    }
    if !rest.is_empty() {
        return Err(Error::Capacity);
    }
    Ok(stored)
}

/// A reordered loan can move an invalid index ahead of a charged guest
/// operation. Verify the whole directory before interpreting any targets.
fn check_directory(host: &impl Storage, view: &View<'_>) -> Result<(), Error> {
    let mut previous_name = 0;
    for start in view
        .imports
        .iter()
        .map(|import| import.module.start)
        .chain(view.exports.iter().map(|export| export.name.start))
    {
        running(host)?;
        if start <= previous_name {
            return Err(Error::Capacity);
        }
        previous_name = start;
    }

    // Targets can overlap. Source payloads have separate length fields.
    let mut end = 0;
    for data in view.data {
        running(host)?;
        if data.bytes.start <= end {
            return Err(Error::Capacity);
        }
        end = data.bytes.end()?;
        if end > view.bytes.len() {
            return Err(Error::Capacity);
        }
    }

    // Empty element vectors can share an initializer boundary. Each
    // segment and each item must still advance through the source.
    let mut next = 0;
    let mut previous = 0;
    for segment in view.elements {
        running(host)?;
        let offset = segment.offset();
        if segment.items.start != next || offset <= previous || offset >= view.bytes.len() {
            return Err(Error::Capacity);
        }
        previous = offset;
        next = segment.items.end()?;
        for item in view.items(segment.items)? {
            running(host)?;
            let offset = item.offset();
            if offset <= previous || offset >= view.bytes.len() {
                return Err(Error::Capacity);
            }
            previous = offset;
        }
    }
    if next != view.items.len() {
        return Err(Error::Capacity);
    }
    Ok(())
}
