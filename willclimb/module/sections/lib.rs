//! Decode section order, lengths, and expressions before checking static semantics.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::mem::size_of;

use willclimb_decode::Reader;
use willclimb_storage::{Buffer, Storage};
use willclimb_types::{
    Bounds, Composite, Control, Data, Element, Error, Export, Field, Func, Global, HeapType,
    Immediate, Import, Init, Item, Local, Mode, Opcode, RefType, Span, Table, Type, ValType, index,
    opcode as op, size,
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
    const GROWTH_FACTOR: usize = 2;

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
            let new = self
                .capacity
                .checked_mul(Self::GROWTH_FACTOR)
                .ok_or(Error::Capacity)?
                .max(1);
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
        parts: &[&[u8]],
        layout: &Layout,
    ) -> Result<Self, Error> {
        let host = m.host;
        let len = if let [bytes] = parts {
            bytes.len()
        } else {
            let mut total = 0usize;
            for part in parts {
                // Empty pieces still cost work to traverse.
                m.charge(1).await?;
                total = total.checked_add(part.len()).ok_or(Error::Capacity)?;
            }
            total
        };
        if host.limits().is_some_and(|limit| len > limit.module_bytes) {
            return Err(Error::Disallowed);
        }
        if !layout.fits(len) {
            return Err(Error::Capacity);
        }
        m.charge(len).await?;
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
        if !parts
            .iter()
            .flat_map(|part| part.iter())
            .take(MODULE_HEADER.len())
            .eq(MODULE_HEADER.iter())
        {
            return Err(Error::Malformed);
        }
        let mut source = Array::new(host);
        source.reserve(m, len).await?;
        layout.reserve(&mut image, m).await?;
        for &part in parts {
            for &b in part {
                source.push(m, b).await?;
            }
        }
        let mut r = Reader::new(source.slice(), 0);
        if r.fixed()? != MODULE_HEADER {
            return Err(Error::Malformed);
        }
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
                image.start = Some(s.u32()?);
            } else if section == Section::DataCount {
                image.data_count = Some(s.u32()?);
            } else {
                let count = s.length()?;
                if section == Section::Type {
                    image.recursion_groups = count;
                }
                if section == Section::Function {
                    image.functions = count;
                }
                if section == Section::Code {
                    image.bodies = count;
                }
                for i in 0..count {
                    image.entry(m, &mut s, section, i).await?;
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
        image.bytes = source;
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
        section: Section,
        i: usize,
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
                        self.table(m, r, Origin::Imported).await?;
                        Item::Table(i)
                    }
                    ExternalKind::Memory => {
                        let i = self.memories.next()?;
                        self.memories.push(m, r.bounds()?).await?;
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
                self.imports.push(m, Import { module, name, item }).await
            }
            Section::Function => self.function(m, r).await,
            Section::Table => self.table(m, r, Origin::Defined).await,
            Section::Memory => self.memories.push(m, r.bounds()?).await,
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
                    ExternalKind::Table => Item::Table(idx),
                    ExternalKind::Memory => Item::Memory(idx),
                    ExternalKind::Global => Item::Global(idx),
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
                start: self.types.slice().len(),
                len: 1,
            }
        };
        let begin = r.pos;
        for _ in 0..group.len {
            let mut final_ = true;
            let mut supertype = None;
            if matches!(r.peek()?, FINAL_SUBTYPE | OPEN_SUBTYPE) {
                final_ = r.byte()? == FINAL_SUBTYPE;
                for _ in 0..r.length()? {
                    if supertype.replace(r.u32()?).is_some() {
                        self.multiple_supers = true;
                    }
                }
            }
            let kind = match r.byte()? {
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
        if r.byte()? != EXCEPTION_ATTRIBUTE {
            return Err(Error::Malformed);
        }
        self.tags.push(m, r.u32()?).await
    }
    async fn global(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        origin: Origin,
    ) -> Result<(), Error> {
        let ty = r.valtype()?;
        let mutable = r.flag()?;
        let init = match origin {
            Origin::Imported => None,
            Origin::Defined => Some(self.expr(m, r, Expression::Initializer).await?),
        };
        self.globals.push(m, Global { ty, mutable, init }).await
    }
    async fn table(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        origin: Origin,
    ) -> Result<(), Error> {
        let explicit = origin == Origin::Defined && r.peek()? == TABLE_WITH_INIT;
        if explicit && r.fixed()? != TABLE_INIT_PREFIX {
            return Err(Error::Malformed);
        }
        let ty = r.reftype()?;
        let bounds = r.bounds()?;
        if bounds.shared {
            return Err(Error::Malformed);
        }
        let init = if explicit {
            Some(self.expr(m, r, Expression::Initializer).await?)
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
        let body = self.expr(m, &mut s, Expression::FunctionBody).await?;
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
        encoding: ModeEncoding,
    ) -> Result<Mode, Error> {
        let index = match encoding {
            ModeEncoding::Passive => return Ok(Mode::Passive),
            ModeEncoding::Declarative => return Ok(Mode::Declarative),
            ModeEncoding::ActiveDefault => DEFAULT_SEGMENT_TARGET,
            ModeEncoding::ActiveIndexed => r.u32()?,
        };
        Ok(Mode::Active {
            index,
            offset: self.expr(m, r, Expression::Initializer).await?,
        })
    }
    async fn element(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
    ) -> Result<(), Error> {
        // Only the expression bit is independent of the mode. Leave any
        // reserved bits in place so the mode decoder rejects them.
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
                Init::Expr(self.expr(m, r, Expression::Initializer).await?)
            } else {
                let idx = r.u32()?;
                self.declare(idx)?;
                Init::Func(idx)
            };
            self.items.push(m, item).await?;
        }
        self.elements.push(m, Element { ty, mode, items }).await
    }

    async fn expr(
        &mut self,
        m: &mut Meter<'_, H, impl Funding>,
        r: &mut Reader<'_>,
        kind: Expression,
    ) -> Result<usize, Error> {
        let start = r.pos;
        // Each unfinished control record links to its parent index. On
        // close, replace the index with the matching end's byte offset.
        let mut top = NO_PARENT;
        loop {
            m.charge(1).await?;
            let pc = r.pos;
            let instr = r.instruction()?;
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
                        self.max_fixed_array = self.max_fixed_array.max(n);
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
                            self.controls.edit().get_mut(top).ok_or(Error::Malformed)?;
                        if !matches!(opener(r, *begin), Some(op::TRY | op::CATCH)) {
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
                op::ELSE => {
                    let (begin, ctrl) =
                        self.controls.edit().get_mut(top).ok_or(Error::Malformed)?;
                    if opener(r, *begin) != Some(op::IF) || ctrl.otherwise.replace(pc).is_some() {
                        return Err(Error::Malformed);
                    }
                }
                op::DELEGATE => {
                    let (begin, ctrl) =
                        self.controls.edit().get_mut(top).ok_or(Error::Malformed)?;
                    if opener(r, *begin) != Some(op::TRY) {
                        return Err(Error::Malformed);
                    }
                    ctrl.otherwise = Some(pc);
                    top = ctrl.end;
                    // The delegate and its immediate together terminate the try.
                    ctrl.end = r.pos.checked_sub(1).ok_or(Error::Malformed)?;
                }
                op::END => {
                    if top == NO_PARENT {
                        return Ok(start);
                    }
                    loop {
                        let (begin, ctrl) =
                            self.controls.edit().get_mut(top).ok_or(Error::Capacity)?;
                        top = ctrl.end;
                        ctrl.end = pc;
                        if !matches!(opener(r, *begin), Some(op::CATCH | op::CATCH_ALL)) {
                            break;
                        }
                        m.charge(1).await?;
                    }
                }
                op::REF_FUNC if kind == Expression::Initializer => {
                    if let Immediate::U32(i) = instr.arg {
                        self.declare(i)?;
                    }
                }
                _ => {}
            }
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
    FunctionBody,
    Initializer,
}

// Only single-byte instructions open control records.
fn opener(r: &Reader<'_>, begin: usize) -> Option<Opcode> {
    r.bytes.get(begin).copied().and_then(op::single)
}
