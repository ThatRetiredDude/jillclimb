//! Decode section order, lengths, and expressions before checking static semantics.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::mem::size_of;

use willclimb_decode::Reader;
use willclimb_storage::{Buffer, Storage};
use willclimb_types::{
    Bounds, Composite, Control, Data, Element, Error, Export, Field, Func, Global, HeapType,
    Immediate, Import, Init, Item, Local, Mode, RefType, Span, Table, Type, ValType, index, size,
};
use willclimb_view::View;

// Use one inventory for cache identity and for the corresponding
// reservations. Cached counts never determine which records are parsed.
macro_rules! sections {
    ($($name:ident),+ $(,)?) => {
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
                image: &mut Image<H>,
                meter: &mut Meter<'_, H, impl Funding>,
            ) -> Result<(), Error>
            where
                H: Storage,
            {
                $(if self.$name > 0 {
                    image.$name.reserve(meter, self.$name).await?;
                })+
                Ok(())
            }
        }
    };
}

sections!(
    funcs, globals, tables, memories, tags, imports, exports, elements, data, types, values,
    fields, locals, items, controls,
);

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
    fn fund(&mut self, work: usize, peak: usize) -> impl Future<Output = Result<(), Error>> + Send;
}

pub struct Meter<'a, H, F> {
    pub host: &'a H,
    funding: &'a mut F,
    available: Limits,
    bytes: usize,
}

impl<'a, H, F> Meter<'a, H, F>
where
    H: Storage,
    F: Funding,
{
    pub const fn new(host: &'a H, available: Limits, funding: &'a mut F) -> Self {
        Self {
            host,
            available,
            funding,
            bytes: available.bytes,
        }
    }
    pub const fn remaining(&self) -> Limits {
        self.available
    }
    pub async fn charge(&mut self, n: usize) -> Result<(), Error> {
        self.admit(n, 0).await
    }
    async fn admit(&mut self, work: usize, peak: usize) -> Result<(), Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        let remaining = self.available.work.checked_sub(work).ok_or(Error::Limit)?;
        self.funding.fund(work, peak).await?;
        self.available.work = remaining;
        Ok(())
    }
}

/// Every growing buffer reserves capacity before appending. Temporary
/// stacks keep their capacity between functions and repay no spent work.
pub struct Array<H: Storage, T: Send + Sync> {
    inner: H::Buffer<T>,
    capacity: usize,
}

impl<H, T> Array<H, T>
where
    H: Storage,
    T: Send + Sync,
{
    pub fn new(host: &H) -> Self {
        Self {
            inner: host.buffer(),
            capacity: 0,
        }
    }
    pub fn slice(&self) -> &[T] {
        self.inner.as_ref()
    }
    pub fn edit(&mut self) -> &mut [T] {
        self.inner.as_mut()
    }
    pub fn pop(&mut self) -> Option<T> {
        self.inner.pop()
    }
    pub fn truncate(&mut self, n: usize) {
        self.inner.truncate(n)
    }
    async fn reserve(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        n: usize,
    ) -> Result<(), Error> {
        let bytes = n.checked_mul(size_of::<T>()).ok_or(Error::Capacity)?;
        let old = self
            .capacity
            .checked_mul(size_of::<T>())
            .ok_or(Error::Capacity)?;
        let remaining = meter
            .available
            .bytes
            .checked_sub(bytes)
            .ok_or(Error::Limit)?;
        let peak = meter.bytes.checked_sub(remaining).ok_or(Error::Capacity)?;
        meter.admit(self.capacity, peak).await?;
        self.inner.reserve(n).map_err(|_| Error::Allocation)?;
        self.capacity = n;
        meter.available.bytes = remaining.checked_add(old).ok_or(Error::Capacity)?;
        Ok(())
    }
    pub async fn push(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        item: T,
    ) -> Result<(), Error> {
        meter.charge(1).await?;
        if self.slice().len() == self.capacity {
            let new = self.capacity.checked_mul(2).ok_or(Error::Capacity)?.max(1);
            self.reserve(meter, new).await?;
        }
        self.inner.push(item).map_err(|_| Error::Allocation)
    }
    fn next(&self) -> Result<u32, Error> {
        index(self.slice().len())
    }
    fn span(&self, r: &mut Reader<'_>) -> Result<Span, Error> {
        Ok(Span {
            start: self.slice().len(),
            len: r.length()?,
        })
    }
}

// All variable-size sections live in host storage. Offsets are relative
// to the original bytes so an image does not borrow its input.
pub struct Image<H: Storage> {
    bytes: Array<H, u8>,
    funcs: Array<H, Func>,
    globals: Array<H, Global>,
    tables: Array<H, Table>,
    memories: Array<H, Bounds>,
    tags: Array<H, u32>,
    imports: Array<H, Import>,
    exports: Array<H, Export>,
    elements: Array<H, Element>,
    data: Array<H, Data>,
    pub types: Array<H, Type>,
    values: Array<H, ValType>,
    fields: Array<H, Field>,
    locals: Array<H, Local>,
    items: Array<H, Init>,
    controls: Array<H, (usize, Control)>,
    start: Option<u32>,
    data_count: Option<u32>,
    functions: usize,
    bodies: usize,
    pub multiple_supers: bool,
    pub recursion_groups: usize,
    pub max_fixed_array: u32,
    pub max_body_bytes: usize,
}

impl<H> Image<H>
where
    H: Storage,
{
    pub async fn read(
        m: &mut Meter<'_, H, impl Funding>,
        bytes: &[u8],
        layout: &Layout,
    ) -> Result<Self, Error> {
        m.charge(bytes.len()).await?;
        let host = m.host;
        let mut image = Self {
            bytes: Array::new(host),
            funcs: Array::new(host),
            globals: Array::new(host),
            tables: Array::new(host),
            memories: Array::new(host),
            tags: Array::new(host),
            imports: Array::new(host),
            exports: Array::new(host),
            elements: Array::new(host),
            data: Array::new(host),
            types: Array::new(host),
            values: Array::new(host),
            fields: Array::new(host),
            locals: Array::new(host),
            items: Array::new(host),
            controls: Array::new(host),
            start: None,
            data_count: None,
            functions: 0,
            bodies: 0,
            multiple_supers: false,
            recursion_groups: 0,
            max_fixed_array: 0,
            max_body_bytes: 0,
        };
        let mut r = Reader::new(bytes, 0);
        if r.fixed::<8>()? != *b"\0asm\x01\0\0\0" {
            return Err(Error::Malformed);
        }
        image.bytes.reserve(m, bytes.len()).await?;
        layout.reserve(&mut image, m).await?;
        for &b in bytes {
            image.bytes.push(m, b).await?
        }
        let mut last = 0;
        while !r.done() {
            let id = r.byte()?;
            let mut s = r.section()?;
            if id == 0 {
                s.name()?;
                continue;
            }
            // The tag and data-count sections have late numeric IDs but
            // appear before globals and code, respectively.
            let order = match id {
                1..=5 => id,
                13 => 6,
                6..=9 => id.checked_add(1).ok_or(Error::Malformed)?,
                12 => 11,
                10 => 12,
                11 => 13,
                _ => return Err(Error::Malformed),
            };
            if order <= last {
                return Err(Error::Malformed);
            }
            last = order;
            match id {
                8 => image.start = Some(s.u32()?),
                12 => image.data_count = Some(s.u32()?),
                _ => {
                    let count = s.length()?;
                    if id == 1 {
                        image.recursion_groups = count;
                    }
                    if id == 3 {
                        image.functions = count;
                    }
                    if id == 10 {
                        image.bodies = count;
                    }
                    for i in 0..count {
                        image.entry(m, &mut s, id, i).await?;
                    }
                }
            }
            if !s.done() {
                return Err(Error::Malformed);
            }
        }
        if image.functions != image.bodies
            || image
                .data_count
                .is_some_and(|n| size(n) != Ok(image.data.slice().len()))
        {
            return Err(Error::Malformed);
        }
        Ok(image)
    }

    pub fn view(&self) -> View<'_> {
        View {
            bytes: self.bytes.slice(),
            funcs: self.funcs.slice(),
            globals: self.globals.slice(),
            tables: self.tables.slice(),
            memories: self.memories.slice(),
            tags: self.tags.slice(),
            imports: self.imports.slice(),
            exports: self.exports.slice(),
            elements: self.elements.slice(),
            data: self.data.slice(),
            types: self.types.slice(),
            values: self.values.slice(),
            fields: self.fields.slice(),
            locals: self.locals.slice(),
            items: self.items.slice(),
            controls: self.controls.slice(),
            start: self.start,
        }
    }

    async fn entry(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        id: u8,
        i: usize,
    ) -> Result<(), Error> {
        match id {
            1 => self.group(m, r).await,
            2 => {
                let module = r.name()?;
                let name = r.name()?;
                let item = match r.byte()? {
                    0 => {
                        let i = self.funcs.next()?;
                        self.function(m, r).await?;
                        Item::Func(i)
                    }
                    1 => {
                        let i = self.tables.next()?;
                        self.table(m, r, false).await?;
                        Item::Table(i)
                    }
                    2 => {
                        let i = self.memories.next()?;
                        self.memories.push(m, r.bounds()?).await?;
                        Item::Memory(i)
                    }
                    3 => {
                        let i = self.globals.next()?;
                        self.global(m, r, false).await?;
                        Item::Global(i)
                    }
                    4 => {
                        let i = self.tags.next()?;
                        self.tag(m, r).await?;
                        Item::Tag(i)
                    }
                    _ => return Err(Error::Malformed),
                };
                self.imports.push(m, Import { module, name, item }).await
            }
            3 => self.function(m, r).await,
            4 => self.table(m, r, true).await,
            5 => self.memories.push(m, r.bounds()?).await,
            6 => self.global(m, r, true).await,
            7 => {
                let name = r.name()?;
                let kind = r.byte()?;
                let idx = r.u32()?;
                let item = match kind {
                    0 => {
                        self.declare(idx)?;
                        Item::Func(idx)
                    }
                    1 => Item::Table(idx),
                    2 => Item::Memory(idx),
                    3 => Item::Global(idx),
                    4 => Item::Tag(idx),
                    _ => return Err(Error::Malformed),
                };
                self.exports.push(m, Export { name, item }).await
            }
            9 => self.element(m, r).await,
            10 => self.body(m, r, i).await,
            11 => {
                let flag = r.u32()?;
                if flag > 2 {
                    return Err(Error::Malformed);
                }
                let mode = self.mode(m, r, flag).await?;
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
            13 => self.tag(m, r).await,
            _ => Err(Error::Malformed),
        }
    }

    async fn group(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        let group = if r.peek()? == 0x4e {
            r.byte()?;
            self.types.span(r)?
        } else {
            Span {
                start: self.types.slice().len(),
                len: 1,
            }
        };
        let begin = r.pos;
        for _ in 0..group.len {
            let mut final_ = true;
            let mut supertype = None;
            if matches!(r.peek()?, 0x4f | 0x50) {
                final_ = r.byte()? == 0x4f;
                for _ in 0..r.length()? {
                    if supertype.replace(r.u32()?).is_some() {
                        self.multiple_supers = true;
                    }
                }
            }
            let kind = match r.byte()? {
                0x60 => Composite::Func {
                    params: self.values(m, r).await?,
                    results: self.values(m, r).await?,
                },
                0x5f => {
                    let span = self.fields.span(r)?;
                    for _ in 0..span.len {
                        self.fields.push(m, r.field()?).await?;
                    }
                    Composite::Struct(span)
                }
                0x5e => Composite::Array(r.field()?),
                _ => return Err(Error::Malformed),
            };
            let canonical = self.types.next()?;
            self.types
                .push(
                    m,
                    Type {
                        final_,
                        supertype,
                        group,
                        kind,
                        canonical,
                        depth: 1,
                        cost: 0,
                    },
                )
                .await?;
        }
        if group.len != 0 {
            self.types
                .edit()
                .get_mut(group.start)
                .ok_or(Error::Capacity)?
                .cost = r.pos.checked_sub(begin).ok_or(Error::Capacity)?;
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
        if r.byte()? != 0 {
            return Err(Error::Malformed);
        }
        self.tags.push(m, r.u32()?).await
    }
    async fn global(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        defined: bool,
    ) -> Result<(), Error> {
        let ty = r.valtype()?;
        let mutable = r.flag()?;
        let init = if defined {
            Some(self.expr(m, r, false).await?)
        } else {
            None
        };
        self.globals.push(m, Global { ty, mutable, init }).await
    }
    async fn table(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        defined: bool,
    ) -> Result<(), Error> {
        let explicit = defined && r.peek()? == 0x40;
        if explicit && r.fixed::<2>()? != [0x40, 0] {
            return Err(Error::Malformed);
        }
        let ty = r.reftype()?;
        let bounds = r.bounds()?;
        if bounds.shared {
            return Err(Error::Malformed);
        }
        let init = if explicit {
            Some(self.expr(m, r, false).await?)
        } else {
            None
        };
        self.tables.push(m, Table { ty, bounds, init }).await
    }
    async fn function(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        self.funcs
            .push(
                m,
                Func {
                    ty: r.u32()?,
                    locals: Span::default(),
                    body: None,
                    declared: false,
                },
            )
            .await
    }
    async fn body(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        i: usize,
    ) -> Result<(), Error> {
        let mut s = r.section()?;
        self.max_body_bytes = self.max_body_bytes.max(s.bytes.len().saturating_sub(s.pos));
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
        let body = self.expr(m, &mut s, true).await?;
        if !s.done() {
            return Err(Error::Malformed);
        }
        let idx = self
            .funcs
            .slice()
            .len()
            .checked_sub(self.functions)
            .and_then(|x| x.checked_add(i))
            .ok_or(Error::Malformed)?;
        let func = self.funcs.edit().get_mut(idx).ok_or(Error::Malformed)?;
        func.body = Some(body);
        func.locals = locals;
        Ok(())
    }
    fn declare(&mut self, idx: u32) -> Result<(), Error> {
        // An unknown function index is a validation error. Finish decoding
        // first so a malformed module is never mistaken for an invalid one.
        if let Some(f) = self.funcs.edit().get_mut(size(idx)?) {
            f.declared = true;
        }
        Ok(())
    }
    async fn mode(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        flag: u32,
    ) -> Result<Mode, Error> {
        match flag {
            1 => Ok(Mode::Passive),
            3 => Ok(Mode::Declarative),
            0 | 2 => {
                let index = if flag == 2 { r.u32()? } else { 0 };
                Ok(Mode::Active {
                    index,
                    offset: self.expr(m, r, false).await?,
                })
            }
            _ => Err(Error::Malformed),
        }
    }
    async fn element(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        let flag = r.u32()?;
        if flag > 7 {
            return Err(Error::Malformed);
        }
        let mode = self.mode(m, r, flag & 3).await?;
        let ty = if flag > 4 {
            r.reftype()?
        } else {
            if (1..=3).contains(&flag) && r.byte()? != 0 {
                return Err(Error::Malformed);
            }
            RefType {
                nullable: flag == 4,
                heap: HeapType::Func,
            }
        };
        let items = self.items.span(r)?;
        for _ in 0..items.len {
            let item = if flag < 4 {
                let idx = r.u32()?;
                self.declare(idx)?;
                Init::Func(idx)
            } else {
                Init::Expr(self.expr(m, r, false).await?)
            };
            self.items.push(m, item).await?;
        }
        self.elements.push(m, Element { ty, mode, items }).await
    }

    async fn expr(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        body: bool,
    ) -> Result<usize, Error> {
        let start = r.pos;
        // Each unfinished control record links to its parent index. On
        // close, replace the index with the matching end's byte offset.
        let mut top = usize::MAX;
        loop {
            m.charge(1).await?;
            let pc = r.pos;
            let instr = r.instruction()?;
            if let (0xfb08, Immediate::Pair(_, n)) = (instr.op, instr.arg) {
                self.max_fixed_array = self.max_fixed_array.max(n);
            }
            // Every function that names a data segment needs the early count,
            // even if the code is unreachable or the data section is absent.
            if body
                && self.data_count.is_none()
                && matches!(instr.op, 0xfc08 | 0xfc09 | 0xfb09 | 0xfb12)
            {
                return Err(Error::Malformed);
            }
            match (instr.op, instr.arg) {
                (2..=4 | 6 | 7 | 0x19 | 0x1f, _) => {
                    // Legacy catches form a forward chain for exception lookup.
                    // Each catch also links back to its predecessor until end.
                    if matches!(instr.op, 7 | 0x19) {
                        let (begin, ctrl) =
                            self.controls.edit().get_mut(top).ok_or(Error::Malformed)?;
                        if !matches!(r.bytes.get(*begin), Some(6 | 7)) {
                            return Err(Error::Malformed);
                        }
                        ctrl.otherwise = Some(pc);
                    }
                    let i = self.controls.slice().len();
                    self.controls
                        .push(
                            m,
                            (
                                pc,
                                Control {
                                    end: top,
                                    otherwise: None,
                                },
                            ),
                        )
                        .await?;
                    top = i;
                }
                (5, _) => {
                    let (begin, ctrl) =
                        self.controls.edit().get_mut(top).ok_or(Error::Malformed)?;
                    if r.bytes.get(*begin) != Some(&4) || ctrl.otherwise.replace(pc).is_some() {
                        return Err(Error::Malformed);
                    }
                }
                (0x18, _) => {
                    let (begin, ctrl) =
                        self.controls.edit().get_mut(top).ok_or(Error::Malformed)?;
                    if r.bytes.get(*begin) != Some(&6) {
                        return Err(Error::Malformed);
                    }
                    ctrl.otherwise = Some(pc);
                    top = ctrl.end;
                    // The delegate and its immediate together terminate the try.
                    ctrl.end = r.pos.checked_sub(1).ok_or(Error::Malformed)?;
                }
                (0x0b, _) => {
                    if top == usize::MAX {
                        return Ok(start);
                    }
                    loop {
                        let (begin, ctrl) =
                            self.controls.edit().get_mut(top).ok_or(Error::Capacity)?;
                        top = ctrl.end;
                        ctrl.end = pc;
                        if !matches!(r.bytes.get(*begin), Some(7 | 0x19)) {
                            break;
                        }
                        m.charge(1).await?;
                    }
                }
                (0xd2, Immediate::U32(i)) if !body => self.declare(i)?,
                _ => {}
            }
        }
    }
}
