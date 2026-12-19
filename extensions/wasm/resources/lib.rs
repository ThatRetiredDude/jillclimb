//! Web IDL conversion precedes prototype lookup. A suspended call keeps its
//! state in private guest records so descriptor getters can re-enter Wasm.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb::{
    ExtensionHost, HostArguments, HostResume, NativeCall, NativeResult, ObjectId, OutputError,
    Value as Js,
};
use jillclimb_extension_definitions::{self as def, Definition};
use jillclimb_extension_interface::{self as setup, EXCEPTION as EXCEPTION_BRAND};
use jillclimb_extension_metadata as brand;
use jillclimb_extension_operands::{
    MAX_SAFE_INTEGER, NativeType, Tag, arg, at, field, integer, invoke, native_global, number,
    object, output_fault,
};
use jillclimb_extension_transfer::Transfer;
use jillclimb_extension_values::{self as values, ordinal};
use willclimb::{
    Error, ExceptionId, GlobalAddr, GlobalEntry, Host, MemoryAddr, MemoryEntry, Store,
    SyncDirection, TableAddr, TagId,
    module::{MemoryBounds, TableBounds},
};
use willclimb_engine::{
    BridgeMemory, bridge_exception_at, bridge_exception_tag, bridge_global, bridge_memory,
    bridge_table,
};

pub const FIRST: u32 = GLOBAL;
pub const LAST: u32 = VALUE_TYPE;

pub const GLOBAL: u32 = 96;
pub const GLOBAL_VALUE: u32 = 97;
pub const GLOBAL_SET: u32 = 98;
pub const TABLE: u32 = 99;
pub const TABLE_LENGTH: u32 = 100;
pub const TABLE_GROW: u32 = 101;
pub const TABLE_GET: u32 = 102;
pub const TABLE_SET: u32 = 103;
pub const MEMORY: u32 = 104;
const MEMORY_BUFFER: u32 = 105;
pub const MEMORY_GROW: u32 = 106;
pub const TAG: u32 = 107;
pub const EXCEPTION: u32 = 108;
const EXCEPTION_STACK: u32 = 109;
const EXCEPTION_IS: u32 = 110;
pub const EXCEPTION_GET: u32 = 111;
const VALUE_TYPE: u32 = 112;

pub const FNV_OFFSET: u32 = 0x811c_9dc5;
pub const FNV_PRIME: u32 = 0x0100_0193;

const MUTABLE: u32 = 1;
const TYPE: u32 = 2;
const TYPE_NAME: u32 = 3;
const ADDRESS: u32 = 4;
const ADDRESS_NAME: u32 = 5;
const INITIAL: u32 = 6;
const LOWER: u32 = 7;
const MAXIMUM: u32 = 8;
const UPPER: u32 = 9;
const SHARED: u32 = 10;
const PARAMETERS: u32 = 11;
const ITEMS: u32 = 12;
const TRACE: u32 = 13;
const PROTOTYPE: u32 = 14;
pub const GLOBAL_INPUT: u32 = 15;
const INDEX: u32 = 16;
pub const PAYLOAD: u32 = 17;

/// Constructor replies store already-coerced booleans in private state.
#[derive(Clone, Copy)]
pub enum Flag {
    Mutable,
    Wide,
    Shared,
}

impl Flag {
    const fn key(self) -> &'static str {
        match self {
            Self::Mutable => "mutable",
            Self::Wide => "wide",
            Self::Shared => "shared",
        }
    }

    /// A missing or damaged reply is not a guest-supplied false.
    pub async fn read<J>(
        self,
        call: &mut NativeCall<'_, J>,
        state: ObjectId,
    ) -> Result<bool, Failure>
    where
        J: ExtensionHost,
    {
        let Js::Boolean(value) = call.own_data(state, self.key()).await? else {
            return Err(Error::InvalidState.into());
        };
        Ok(value)
    }
}

pub enum Action {
    Complete(NativeResult),
    Read(GlobalEntry),
    GlobalInput(ObjectId, NativeType, Js),
    Write(ObjectId, Js),
    Construct(ObjectId, ObjectId),
    Indexed(ObjectId, u64),
    Payload(ObjectId, Js),
}

pub enum Image {
    Fixed(Definition<'static>),
    Signature(Signature),
    InvalidInitializer(TableBounds),
}

impl Image {
    /// Revalidate each descriptor after reentry while filling the private buffer.
    pub async fn signature<J>(
        call: &mut NativeCall<'_, J>,
        params: ObjectId,
    ) -> Result<Self, Failure>
    where
        J: ExtensionHost,
    {
        let count = offset(call, params, "length").await?;
        if count > J::ADDRESSABLE_BYTES {
            return Err(Failure::Range);
        }
        let bytes = call
            .indexed_buffer(params, ordinal(count)?, |value| {
                let parameter = jillclimb_extension_operands::TagParameter::parse(code(value)?)?;
                Ok::<_, Failure>(parameter.code())
            })
            .await??;
        Ok(Self::Signature(Signature { bytes, count }))
    }

    pub fn get<'a, J>(&self, call: &'a NativeCall<'_, J>) -> Result<Definition<'a>, Error>
    where
        J: ExtensionHost,
    {
        match self {
            Self::Fixed(image) => Ok(*image),
            Self::InvalidInitializer(bounds) => Ok(Definition::Table {
                element: def::Element::parse(def::FUNCREF)?,
                bounds: *bounds,
            }),
            Self::Signature(signature) => Ok(Definition::Tag(
                call.bytes_by_id(signature.bytes)
                    .map_err(|_| Error::InvalidState)?
                    .filter(|bytes| bytes.len() == signature.count)
                    .ok_or(Error::InvalidState)?,
            )),
        }
    }
}

impl From<Definition<'static>> for Image {
    fn from(definition: Definition<'static>) -> Self {
        Self::Fixed(definition)
    }
}

/// A completed parameter buffer and the extent used to build it.
pub struct Signature {
    bytes: ObjectId,
    count: usize,
}

pub enum Failure {
    Wasm(Error),
    Range,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Wasm(error)
    }
}

impl From<OutputError> for Failure {
    fn from(error: OutputError) -> Self {
        Self::Wasm(output_fault(error))
    }
}

pub async fn install<J>(call: &mut NativeCall<'_, J>, ctx: ObjectId) -> Result<(), OutputError>
where
    J: ExtensionHost,
{
    let global = setup::constructor(call, ctx, "Global", GLOBAL, 1).await?;
    setup::accessor(
        call,
        ctx,
        global,
        "value",
        ("get value", GLOBAL_VALUE),
        Some(("set value", GLOBAL_SET)),
    )
    .await?;
    setup::method(call, ctx, global, "valueOf", GLOBAL_VALUE, 0).await?;
    let table = setup::constructor(call, ctx, "Table", TABLE, 1).await?;
    setup::accessor(
        call,
        ctx,
        table,
        "length",
        ("get length", TABLE_LENGTH),
        None,
    )
    .await?;
    for (key, id) in [("grow", TABLE_GROW), ("get", TABLE_GET), ("set", TABLE_SET)] {
        setup::method(call, ctx, table, key, id, 1).await?;
    }
    let memory = setup::constructor(call, ctx, "Memory", MEMORY, 1).await?;
    setup::accessor(
        call,
        ctx,
        memory,
        "buffer",
        ("get buffer", MEMORY_BUFFER),
        None,
    )
    .await?;
    setup::method(call, ctx, memory, "grow", MEMORY_GROW, 1).await?;
    setup::constructor(call, ctx, "Tag", TAG, 1).await?;
    let exception = setup::constructor(call, ctx, "Exception", EXCEPTION, 2).await?;
    setup::accessor(
        call,
        ctx,
        exception,
        "stack",
        ("get stack", EXCEPTION_STACK),
        None,
    )
    .await?;
    setup::method(call, ctx, exception, "is", EXCEPTION_IS, 1).await?;
    setup::method(call, ctx, exception, "getArg", EXCEPTION_GET, 2).await?;
    let mapper = call.method("", 1, ctx, VALUE_TYPE, false).await?;
    call.put(ctx, "valueType", Js::Object(mapper)).await
}

pub async fn dispatch<H, J>(
    store: &mut Store<'_, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    id: u32,
) -> Result<Action, Failure>
where
    H: Host,
    J: ExtensionHost,
{
    let Some((resume, result)) = call.resumed() else {
        if matches!(id, GLOBAL_VALUE | GLOBAL_SET) {
            let receiver = call.receiver();
            let (record, i) = slot(call, ctx, receiver, brand::GLOBAL).await?;
            let global = bridge_global(store, GlobalAddr(i))?;
            let (info, t) = native_global(store, global)?;
            t.exposed()?;
            if id == GLOBAL_VALUE {
                return Ok(Action::Read(global));
            }
            if !info.mutable() {
                return Err(Error::Argument.into());
            }
            return Ok(Action::GlobalInput(record, t, arg(call, 0)));
        }
        return Ok(Action::Complete(
            pin!(start_resource(store, call, ctx, id)).await?,
        ));
    };
    let value = match result {
        Ok(v) => v,
        Err(e) => return Ok(Action::Complete(NativeResult::Throw(e))),
    };
    Ok(match resume.step {
        PROTOTYPE => {
            let state = object(resume.state)?;
            let receiver = call.object(Some(object(value)?)).await?;
            call.put(state, "receiver", Js::Object(receiver)).await?;
            Action::Construct(state, receiver)
        }
        GLOBAL_INPUT => Action::Write(object(resume.state)?, value),
        INDEX => Action::Indexed(object(resume.state)?, size(call, value)?),
        PAYLOAD => Action::Payload(object(resume.state)?, value),
        _ => Action::Complete(pin!(resume_resource(call, ctx, id, resume, value)).await?),
    })
}

async fn start_resource<H, J>(
    store: &mut Store<'_, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    id: u32,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
    H: Host,
{
    let input = arg(call, 0);
    let receiver = call.receiver();
    match id {
        GLOBAL | TABLE | MEMORY | TAG | EXCEPTION => {
            if call.new_target().is_none() || !matches!(input, Js::Object(_)) {
                return Err(Error::Argument.into());
            }
            let state = call.state(&[]).await?;
            let (key, step) = match id {
                GLOBAL => ("mutable", MUTABLE),
                TABLE => ("element", TYPE),
                MEMORY => ("address", ADDRESS),
                TAG => ("parameters", PARAMETERS),
                EXCEPTION => {
                    let (_, tag) = slot(call, ctx, input, brand::TAG).await?;
                    call.put(state, "tag", Js::Number(number(tag)?)).await?;
                    let payload = arg(call, 1);
                    return items(call, ctx, payload, Js::Undefined, state).await;
                }
                _ => return Err(Error::InvalidState.into()),
            };
            property(call, ctx, input, key, step, state).await
        }
        VALUE_TYPE => string(call, ctx, input, TYPE_NAME, Js::Undefined).await,
        TABLE_LENGTH | TABLE_GROW | TABLE_SET | TABLE_GET => {
            let (record, i) = slot(call, ctx, receiver, brand::TABLE).await?;
            let (_, bounds, len) = store.table_type(bridge_table(store, TableAddr(i))?)?;
            if id == TABLE_LENGTH {
                return output_size(call, len, bounds.wide()).await;
            }
            index(call, ctx, input, bounds.wide(), INDEX, record).await
        }
        MEMORY_GROW | MEMORY_BUFFER => {
            let (record, i) = slot(call, ctx, receiver, brand::MEMORY).await?;
            let mem = bridge_memory(store, MemoryAddr(i))?;
            if id == MEMORY_BUFFER {
                return memory_buffer(store, call, ctx, record, mem).await;
            }
            index(
                call,
                ctx,
                input,
                store.memory_type(mem)?.wide(),
                INDEX,
                record,
            )
            .await
        }
        EXCEPTION_IS | EXCEPTION_GET | EXCEPTION_STACK => {
            let (record, i) = slot(call, ctx, receiver, EXCEPTION_BRAND).await?;
            if id == EXCEPTION_STACK {
                return Ok(NativeResult::Return(Js::Undefined));
            }
            let (_, tag) = slot(call, ctx, input, brand::TAG).await?;
            if id == EXCEPTION_IS {
                return Ok(NativeResult::Return(Js::Boolean(
                    bridge_exception_tag(store, bridge_exception_at(store, ExceptionId(i))?)?
                        == TagId(tag),
                )));
            }
            let position = arg(call, 1);
            index(call, ctx, position, false, INDEX, record).await
        }
        _ => Err(Error::InvalidState.into()),
    }
}

async fn resume_resource<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    id: u32,
    resume: HostResume,
    value: Js,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    let HostResume { step, state } = resume;
    if id == VALUE_TYPE {
        return Ok(NativeResult::Return(Js::Number(f64::from(value_type(
            call, value,
        )?))));
    }
    let state = object(state)?;
    let input = arg(call, 0);
    match step {
        MUTABLE => {
            let flag = call.truthy(value)?;
            call.put(state, Flag::Mutable.key(), Js::Boolean(flag))
                .await?;
            property(call, ctx, input, "value", TYPE, state).await
        }
        TYPE => string(call, ctx, value, TYPE_NAME, Js::Object(state)).await,
        TYPE_NAME => {
            let t = value_type(call, value)?;
            call.put(state, "type", Js::Number(f64::from(t))).await?;
            if id == GLOBAL {
                return prototype(call, ctx, state, id).await;
            }
            def::Element::parse(t)?;
            property(call, ctx, input, "address", ADDRESS, state).await
        }
        ADDRESS if !matches!(value, Js::Undefined) => {
            string(call, ctx, value, ADDRESS_NAME, Js::Object(state)).await
        }
        ADDRESS | ADDRESS_NAME => {
            let wide = if step == ADDRESS {
                false
            } else {
                match value_type(call, value)? {
                    def::I32 => false,
                    def::I64 => true,
                    _ => return Err(Error::Argument.into()),
                }
            };
            call.put(state, Flag::Wide.key(), Js::Boolean(wide)).await?;
            property(call, ctx, input, "initial", INITIAL, state).await
        }
        INITIAL | MAXIMUM if step == INITIAL || !matches!(value, Js::Undefined) => {
            let wide = Flag::Wide.read(call, state).await?;
            index(
                call,
                ctx,
                value,
                wide,
                if step == INITIAL { LOWER } else { UPPER },
                state,
            )
            .await
        }
        LOWER => {
            size(call, value)?;
            call.put(state, "min", value).await?;
            property(call, ctx, input, "maximum", MAXIMUM, state).await
        }
        MAXIMUM | UPPER => {
            if step == UPPER {
                size(call, value)?;
                call.put(state, "max", value).await?;
            }
            if id == MEMORY {
                return property(call, ctx, input, "shared", SHARED, state).await;
            }
            prototype(call, ctx, state, id).await
        }
        SHARED => {
            let flag = call.truthy(value)?;
            call.put(state, Flag::Shared.key(), Js::Boolean(flag))
                .await?;
            prototype(call, ctx, state, id).await
        }
        PARAMETERS => {
            let mapper = call.own_data(ctx, "valueType").await?;
            items(call, ctx, value, mapper, state).await
        }
        ITEMS => {
            call.put(state, "items", value).await?;
            let options = arg(call, 2);
            if id == EXCEPTION && !matches!(options, Js::Null | Js::Undefined) {
                return property(call, ctx, options, "traceStack", TRACE, state).await;
            }
            prototype(call, ctx, state, id).await
        }
        TRACE => prototype(call, ctx, state, id).await,
        _ => Err(Error::InvalidState.into()),
    }
}

/// Invalidate private mirrors at every guest boundary, even on traps.
/// Allocation of replacement buffers can wait until the next getter.
pub async fn sync_memories<H, J>(
    store: &mut Store<'_, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    direction: SyncDirection,
) -> Result<(), Error>
where
    J: ExtensionHost,
    H: Host,
{
    let mirrors = values::field(call, ctx, "memories").await?;
    let count = offset(call, mirrors, "length").await?;
    for i in 0..count {
        let record = values::get(call, mirrors, ordinal(i)?).await?;
        sync_record(
            store,
            call,
            object(record).map_err(output_fault)?,
            direction,
        )
        .await?;
    }
    Ok(())
}

pub async fn sync_record<H, J>(
    store: &mut Store<'_, H>,
    call: &mut NativeCall<'_, J>,
    record: ObjectId,
    direction: SyncDirection,
) -> Result<(), Error>
where
    J: ExtensionHost,
    H: Host,
{
    let Js::Object(buffer) = values::get(call, record, "buffer").await? else {
        return Ok(());
    };
    let id = MemoryAddr(offset(call, record, "id").await?);
    let mem = bridge_memory(store, id)?;
    let shared = store.memory_type(mem)?.shared();
    if matches!(direction, SyncDirection::Refresh)
        && !shared
        && store.memory_epoch(mem)? != offset(call, record, "generation").await?
    {
        let mirror = call
            .mirror_id_by_id(buffer)
            .map_err(|_| Error::InvalidState)?;
        BridgeMemory::new(store, mem)?.detach_memory_mirror(mirror, |obsolete| {
            call.detach_bound(buffer, obsolete)
                .map_err(|_| Error::InvalidState)
        })?;
        return values::put(call, record, "buffer", Js::Undefined).await;
    }
    let len = offset(call, record, "size").await?;
    Transfer::new(store, call, mem, buffer, len, direction)
        .await?
        .apply()
}

async fn memory_buffer<H, J>(
    store: &mut Store<'_, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    record: ObjectId,
    mem: MemoryEntry,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
    H: Host,
{
    let generation = call.own_data(record, "generation").await?;
    let next = Js::Number(number(store.memory_epoch(mem)?)?);
    if generation == next {
        return Ok(NativeResult::Return(call.own_data(record, "buffer").await?));
    }
    let len = store.memory(mem)?.len();
    let shared = store.memory_type(mem)?.shared();
    // Growth can succeed even when the JS getter must throw a range error.
    if len > J::ADDRESSABLE_BYTES {
        return Err(Failure::Range);
    }
    let buffer = if shared {
        let pending = call.prepare_mirror(len).await?;
        // An old shared prefix can receive writes even after growth.
        sync_record(store, call, record, SyncDirection::Publish).await?;
        let previous = if matches!(generation, Js::Undefined) {
            None
        } else {
            Some(field(call, record, "buffer").await?)
        };
        let mirror = previous
            .map(|b| call.mirror_id_by_id(b))
            .transpose()
            .map_err(|_| Error::InvalidState)?;
        let owner = BridgeMemory::new(store, mem)?.check_memory_alias(mirror, len)?;
        call.alias_mirror(previous, pending, owner).await?
    } else {
        call.buffer(len, false).await?
    };
    Transfer::new(store, call, mem, buffer, len, SyncDirection::Refresh)
        .await?
        .apply()?;
    call.put(record, "size", Js::Number(number(len)?)).await?;
    call.put(record, "generation", next).await?;
    call.put(record, "buffer", Js::Object(buffer)).await?;
    if matches!(generation, Js::Undefined) {
        let mirrors = field(call, ctx, "memories").await?;
        let count = ordinal(offset(call, mirrors, "length").await?)?;
        call.put(mirrors, count, Js::Object(record)).await?;
        call.put(
            mirrors,
            "length",
            Js::Number(f64::from(count.checked_add(1).ok_or(Error::Overflow)?)),
        )
        .await?;
    }
    Ok(NativeResult::Return(Js::Object(buffer)))
}
async fn prototype<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    state: ObjectId,
    id: u32,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    let (name, kind) = match id {
        GLOBAL => ("Global", brand::GLOBAL),
        TABLE => ("Table", brand::TABLE),
        MEMORY => ("Memory", brand::MEMORY),
        TAG => ("Tag", brand::TAG),
        EXCEPTION => ("Exception", EXCEPTION_BRAND),
        _ => return Err(Error::InvalidState.into()),
    };
    let target = call.new_target().ok_or(Error::Argument)?;
    let args = HostArguments::Three([
        Js::Object(target),
        call.own_data(ctx, name).await?,
        Js::Number(f64::from(kind)),
    ]);
    Ok(invoke(call, ctx, "prototype", args, PROTOTYPE, Js::Object(state)).await?)
}

pub async fn slot<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
    kind: u8,
) -> Result<(ObjectId, usize), Error>
where
    J: ExtensionHost,
{
    let record = values::slot(call, ctx, input)
        .await?
        .ok_or(Error::Argument)?;
    if offset(call, record, "kind").await? != usize::from(kind) {
        return Err(Error::Argument);
    }
    Ok((record, offset(call, record, "id").await?))
}

pub async fn offset<J>(
    call: &mut NativeCall<'_, J>,
    state: ObjectId,
    key: &str,
) -> Result<usize, Error>
where
    J: ExtensionHost,
{
    at(&[values::get(call, state, key).await?], 0)
}

pub fn code(v: Js) -> Result<u8, Error> {
    u8::try_from(integer(&v)?).map_err(|_| Error::Argument)
}

async fn property<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
    key: &str,
    step: u32,
    state: ObjectId,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    let key = Js::String(call.intern_str(key).await?);
    Ok(invoke(
        call,
        ctx,
        "get",
        HostArguments::Two([input, key]),
        step,
        Js::Object(state),
    )
    .await?)
}

async fn items<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
    mapper: Js,
    state: ObjectId,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    if !matches!(input, Js::Object(_)) {
        return Err(Error::Argument.into());
    }
    let args = HostArguments::Three([input, Js::Object(ctx), mapper]);
    Ok(invoke(call, ctx, "items", args, ITEMS, Js::Object(state)).await?)
}

async fn string<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
    step: u32,
    state: Js,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    Ok(NativeResult::Call {
        callee: field(call, ctx, "concat").await?,
        receiver: Js::String(call.intern_str("").await?),
        new_target: None,
        args: HostArguments::One(input),
        resume: HostResume { step, state },
    })
}

fn value_type<J>(call: &NativeCall<'_, J>, v: Js) -> Result<u8, Error>
where
    J: ExtensionHost,
{
    let Js::String(id) = v else {
        return Err(Error::Argument);
    };
    let units = call.string(id).map_err(|_| Error::InvalidState)?;
    for (name, t) in [
        ("i32", def::I32),
        ("i64", def::I64),
        ("f32", def::F32),
        ("f64", def::F64),
        ("v128", def::V128),
        ("anyfunc", def::FUNCREF),
        ("externref", def::EXTERNREF),
    ] {
        if name.encode_utf16().eq(units.iter().copied()) {
            return Ok(t);
        }
    }
    Err(Error::Argument)
}

pub async fn initial<J>(call: &mut NativeCall<'_, J>, t: NativeType) -> Result<Js, Failure>
where
    J: ExtensionHost,
{
    let value = arg(call, 1);
    if !matches!(value, Js::Undefined) {
        return Ok(value);
    }
    if t.non_null() {
        return Err(Error::Argument.into());
    }
    Ok(match t.exposed()? {
        Tag::I64 => call.bigint64(0, false).await?,
        Tag::I32 | Tag::F32 | Tag::F64 => Js::Number(0.0),
        Tag::EXTERN => Js::Undefined,
        _ => Js::Null,
    })
}

pub async fn memory_bounds<J>(
    call: &mut NativeCall<'_, J>,
    state: ObjectId,
) -> Result<MemoryBounds, Failure>
where
    J: ExtensionHost,
{
    let (wide, min, max) = bounds(call, state).await?;
    if Flag::Shared.read(call, state).await? {
        MemoryBounds::new_shared(wide, min, max.ok_or(Error::Argument)?)
    } else {
        MemoryBounds::new(wide, min, max)
    }
    .map_err(|_| Failure::Range)
}

pub async fn table_bounds<J>(
    call: &mut NativeCall<'_, J>,
    state: ObjectId,
) -> Result<TableBounds, Failure>
where
    J: ExtensionHost,
{
    let (wide, min, max) = bounds(call, state).await?;
    TableBounds::new(wide, min, max).map_err(|_| Failure::Range)
}

async fn bounds<J>(
    call: &mut NativeCall<'_, J>,
    state: ObjectId,
) -> Result<(bool, u64, Option<u64>), Failure>
where
    J: ExtensionHost,
{
    let lower = call.own_data(state, "min").await?;
    let upper = call.own_data(state, "max").await?;
    let min = size(call, lower)?;
    let max = if matches!(upper, Js::Undefined) {
        None
    } else {
        Some(size(call, upper)?)
    };
    let wide = Flag::Wide.read(call, state).await?;
    Ok((wide, min, max))
}

async fn index<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
    wide: bool,
    step: u32,
    state: ObjectId,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    let (callee, args) = if wide {
        // ToBigInt rejects number primitives. A width beyond the runtime's
        // maximum BigInt size preserves the signed result for the range check.
        let width = number(usize::try_from(MAX_SAFE_INTEGER).map_err(|_| Error::Overflow)?)?;
        ("asIntN", HostArguments::Two([Js::Number(width), input]))
    } else {
        ("trunc", HostArguments::One(input))
    };
    Ok(invoke(call, ctx, callee, args, step, Js::Object(state)).await?)
}

fn size<J>(call: &NativeCall<'_, J>, value: Js) -> Result<u64, Error>
where
    J: ExtensionHost,
{
    let Js::BigInt(id) = value else {
        return u32::try_from(integer(&value)?)
            .map(u64::from)
            .map_err(|_| Error::Argument);
    };
    let n = call.bigint(id).map_err(|_| Error::InvalidState)?;
    if n.negative() {
        return Err(Error::Argument);
    }
    match n.limbs() {
        [] => Ok(0),
        [lo] => Ok(u64::from(*lo)),
        [lo, hi] => Ok(u64::from(*lo) | (u64::from(*hi) << u32::BITS)),
        _ => Err(Error::Argument),
    }
}

pub fn position(value: u64) -> Result<usize, Failure> {
    if value > MAX_SAFE_INTEGER {
        return Err(Failure::Range);
    }
    usize::try_from(value).map_err(|_| Failure::Range)
}

pub const fn growth(v: willclimb::Growth) -> Result<usize, Failure> {
    match v {
        willclimb::Growth::Previous(n) => Ok(n),
        willclimb::Growth::Refused => Err(Failure::Range),
    }
}

pub async fn output_size<J>(
    call: &mut NativeCall<'_, J>,
    n: usize,
    wide: bool,
) -> Result<NativeResult, Failure>
where
    J: ExtensionHost,
{
    let value = if wide {
        call.bigint64(u64::try_from(n).map_err(|_| Error::Overflow)?, false)
            .await?
    } else {
        Js::Number(number(n)?)
    };
    Ok(NativeResult::Return(value))
}
