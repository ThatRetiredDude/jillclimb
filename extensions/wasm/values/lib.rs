//! Convert typed operands without exposing store addresses to guest code.
//! The private registry preserves wrapper identity through reentry and restore.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;
use core::pin::pin;

use climb_float::encode_single;
use jillclimb::{
    ExtensionHost, HostArguments, HostKey, NativeCall, NativeResult, ObjectId,
    RealmIntrinsic as Intrinsic, Value as Js,
};
use jillclimb_binary::to_int32;
use jillclimb_extension_interface::INSTANCE;
use jillclimb_extension_metadata::{FUNC, GLOBAL, MEMORY, TABLE, TAG};
use jillclimb_extension_operands::{
    Decoded, NativeType, Tag, at, brand, declared_global, integer, invoke, number, output_fault,
};
use willclimb::module::{HeapType, Item, ValType};
use willclimb::{
    Binding, EqRef, Error, Extern, FuncAddr, GlobalAddr, GlobalEntry, Growth, Host, I31,
    MemoryAddr, Module, Reference, Step, Store, TableAddr, TableEntry, TagId, Value,
};
use willclimb_engine::{self as bridge, Admission, TableWrite};

pub const DENY: u32 = 171;
pub const STRUCT: u8 = 107;
pub const ARRAY: u8 = 106;

/// While an index is provisional, no other operation may use this call to
/// publish a key. A refused write or an empty grow drops the candidate.
pub struct Operand<'a, 'b, J: ExtensionHost> {
    call: &'a mut NativeCall<'b, J>,
    source: Source,
}

impl<'a, 'b, J: ExtensionHost> Operand<'a, 'b, J> {
    pub const fn ready(call: &'a mut NativeCall<'b, J>, decoded: Decoded) -> Self {
        Self {
            call,
            source: Source::Ready(decoded),
        }
    }

    pub const fn is_null(&self) -> bool {
        matches!(
            self.source.decoded(),
            Decoded::Value(Value::Ref(Reference::Null))
        )
    }

    pub async fn new_global<'m, H>(
        self,
        store: &mut Store<'m, H>,
        module: &'m Module<H>,
    ) -> Result<GlobalEntry, Error>
    where
        H: Host,
    {
        let value = value(store, self.source.decoded()).await?;
        let value = bridge::bridge_value(store, value)?;
        let global = store.new_global(module, value).await?;
        self.publish(store).await?;
        Ok(global)
    }

    pub async fn set_global<H>(
        self,
        store: &mut Store<'_, H>,
        global: GlobalEntry,
    ) -> Result<(), Error>
    where
        H: Host,
    {
        bridge::bridge_global_set(store, global, self.source.decoded()).await?;
        self.publish(store).await?;
        Ok(())
    }

    pub async fn write_table<H>(
        self,
        store: &mut Store<'_, H>,
        table: TableEntry,
        op: TableWrite,
    ) -> Result<Option<Growth>, Error>
    where
        H: Host,
    {
        let empty = matches!(op, TableWrite::Grow(0));
        let outcome = bridge::bridge_table_write(store, table, op, self.source.decoded()).await?;
        if !empty && !matches!(outcome, Some(Growth::Refused)) {
            self.publish(store).await?;
        }
        Ok(outcome)
    }

    async fn publish<H>(self, store: &mut Store<'_, H>) -> Result<(), Error>
    where
        H: Host,
    {
        if let Some(append) = self.source.append() {
            bridge::bridge_publish(store, append.publish(self.call)).await?;
        }
        Ok(())
    }

    pub async fn commit(self) -> Result<Decoded, Error> {
        let decoded = self.source.decoded();
        if let Some(append) = self.source.append() {
            append.publish(self.call).await?;
        }
        Ok(decoded)
    }
}

// A provisional operand always uses the ordinal in its pending write.
enum Source {
    Ready(Decoded),
    Host(Key),
    Extern(Key),
}

impl Source {
    const fn decoded(&self) -> Decoded {
        match self {
            Self::Ready(value) => *value,
            Self::Host(entry) => Decoded::Value(Value::Ref(Reference::Host(entry.id()))),
            Self::Extern(entry) => Decoded::Value(Value::Ref(Reference::Extern(entry.id()))),
        }
    }

    const fn append(self) -> Option<Append> {
        match self {
            Self::Host(Key::Fresh(entry)) | Self::Extern(Key::Fresh(entry)) => Some(entry),
            Self::Ready(_) | Self::Host(Key::Existing(_)) | Self::Extern(Key::Existing(_)) => None,
        }
    }
}

enum Key {
    Existing(u32),
    Fresh(Append),
}

impl Key {
    const fn id(&self) -> u32 {
        match self {
            Self::Existing(id) => *id,
            Self::Fresh(entry) => entry.id,
        }
    }
}

/// The ordinary map preserves its first NaN, including in older checkpoints.
/// Additional NaNs use a disjoint map with injective finite numeric keys.
#[derive(Clone, Copy)]
enum IndexKey {
    Ordinary(Js),
    Payload(u64),
}

impl IndexKey {
    const fn parts(self) -> (&'static str, Js) {
        match self {
            Self::Ordinary(v) => ("ids", v),
            Self::Payload(bits) => {
                // Preserve sign and fraction, replacing the all-ones exponent.
                const EXPONENT: u64 = f64::INFINITY.to_bits();
                let finite = (bits & !EXPONENT) | 1.0_f64.to_bits();
                ("payloads", Js::Number(f64::from_bits(finite)))
            }
        }
    }
}

struct Append {
    dest: ObjectId,
    key: IndexKey,
    v: Js,
    i: u32,
    id: u32,
    next: u32,
}

impl Append {
    async fn publish<J>(self, call: &mut NativeCall<'_, J>) -> Result<(), Error>
    where
        J: ExtensionHost,
    {
        let Self {
            dest,
            key,
            v,
            i,
            id,
            next,
        } = self;
        put(call, dest, i, v).await?;
        let (name, key) = key.parts();
        let ids = if let Js::Object(map) = get(call, dest, name).await? {
            map
        } else {
            let map = call.private_map(false).await.map_err(output_fault)?;
            put(call, dest, name, Js::Object(map)).await?;
            map
        };
        call.map_set(ids, key, Js::Number(f64::from(id)))
            .await
            .map_err(output_fault)?;
        put(call, dest, "length", Js::Number(f64::from(next))).await?;
        Ok(())
    }
}

/// Failed links must not reserve identities. Only the linker can stage
/// keys, and it owns this batch until it can publish them without reentry.
struct ImportStage<'a, 'b, J: ExtensionHost> {
    call: &'a mut NativeCall<'b, J>,
    ctx: ObjectId,
    entries: Stage,
}

impl<'a, 'b, J: ExtensionHost> ImportStage<'a, 'b, J> {
    async fn new(call: &'a mut NativeCall<'b, J>, ctx: ObjectId) -> Result<Self, Error> {
        let entries = Stage(call.object(None).await.map_err(output_fault)?);
        Ok(Self { call, ctx, entries })
    }

    async fn encode(&mut self, ty: NativeType, v: Js) -> Result<Decoded, Error> {
        prepare_in(self.call, self.ctx, ty, v, Some(self.entries))
            .await?
            .commit()
            .await
    }

    /// Failed links drop their provisional keys. Linking cannot reenter the
    /// guest between assigning these indices and publishing them here.
    async fn commit(self) -> Result<(), Error> {
        for i in 0..self.entries.len(self.call).await? {
            let v = get(self.call, self.entries.0, i).await?;
            if let Key::Fresh(append) = lookup(self.call, self.ctx, None, v).await? {
                append.publish(self.call).await?;
            }
        }
        Ok(())
    }
}

/// Only a fresh staging table can lack a header.
#[derive(Clone, Copy)]
struct Stage(ObjectId);

impl Stage {
    async fn len<J>(self, call: &mut NativeCall<'_, J>) -> Result<u32, Error>
    where
        J: ExtensionHost,
    {
        let n = get(call, self.0, "length").await?;
        if n == Js::Undefined {
            return Ok(0);
        }
        stored_ordinal(n)
    }
}

pub async fn get<'k, J>(
    call: &mut NativeCall<'_, J>,
    obj: ObjectId,
    key: impl Into<HostKey<'k>> + Send,
) -> Result<Js, Error>
where
    J: ExtensionHost,
{
    call.own_data(obj, key).await.map_err(output_fault)
}
pub async fn put<'k, J>(
    call: &mut NativeCall<'_, J>,
    obj: ObjectId,
    key: impl Into<HostKey<'k>> + Send,
    value: Js,
) -> Result<(), Error>
where
    J: ExtensionHost,
{
    call.put(obj, key, value).await.map_err(output_fault)
}
pub async fn field<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    name: &str,
) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
{
    jillclimb_extension_operands::field(call, ctx, name)
        .await
        .map_err(output_fault)
}
pub fn ordinal(n: usize) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| Error::Overflow)
}
const fn maybe(value: Js) -> Result<Option<ObjectId>, Error> {
    match value {
        Js::Object(id) => Ok(Some(id)),
        Js::Undefined => Ok(None),
        Js::Number(_)
        | Js::String(_)
        | Js::Null
        | Js::Symbol(_)
        | Js::Boolean(_)
        | Js::BigInt(_) => Err(Error::InvalidState),
    }
}
pub async fn slot<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
) -> Result<Option<ObjectId>, Error>
where
    J: ExtensionHost,
{
    maybe(brand(call, ctx, input).await.map_err(output_fault)?)
}

pub async fn cached<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    kind: u8,
    id: usize,
) -> Result<Option<ObjectId>, Error>
where
    J: ExtensionHost,
{
    let cache = field(call, ctx, "cached").await?;
    let Some(group) = maybe(get(call, cache, u32::from(kind)).await?)? else {
        return Ok(None);
    };
    maybe(get(call, group, ordinal(id)?).await?)
}
pub async fn bind<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    object: ObjectId,
    kind: u8,
    id: usize,
) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
{
    let slots = field(call, ctx, "slots").await?;
    let record = call
        .state(&[
            ("kind", Js::Number(f64::from(kind))),
            ("id", Js::Number(number(id)?)),
        ])
        .await
        .map_err(output_fault)?;
    call.map_set(slots, Js::Object(object), Js::Object(record))
        .await
        .map_err(output_fault)?;
    if kind != INSTANCE {
        let cache = field(call, ctx, "cached").await?;
        let key = u32::from(kind);
        let group = if let Some(group) = maybe(get(call, cache, key).await?)? {
            group
        } else {
            let group = call.object(None).await.map_err(output_fault)?;
            put(call, cache, key, Js::Object(group)).await?;
            group
        };
        put(call, group, ordinal(id)?, Js::Object(object)).await?;
    }
    Ok(record)
}

/// Guest coercion runs on the VM stack in the callback's realm.
pub async fn conversion<J>(
    call: &mut NativeCall<'_, J>,
    realm: ObjectId,
    ty: NativeType,
    value: Js,
    step: u32,
    state: Js,
) -> Result<Option<NativeResult>, Error>
where
    J: ExtensionHost,
{
    let (name, args) = match ty.exposed()? {
        Tag::I32 | Tag::F32 | Tag::F64 if !matches!(value, Js::Number(_)) => {
            ("toNumber", HostArguments::One(value))
        }
        Tag::I64 if !matches!(value, Js::BigInt(_)) => {
            ("asIntN", HostArguments::Two([Js::Number(64.0), value]))
        }
        _ => return Ok(None),
    };
    invoke(call, realm, name, args, step, state)
        .await
        .map(Some)
        .map_err(output_fault)
}

pub async fn encode<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    ty: NativeType,
    v: Js,
) -> Result<Decoded, Error>
where
    J: ExtensionHost,
{
    prepare_in(call, ctx, ty, v, None).await?.commit().await
}

/// Only unrestricted reference inputs can need a new registry key. Any
/// non-null guest value passes this check without running guest code.
pub const fn deferred(ty: NativeType, value: Js) -> bool {
    matches!(ty.exposed(), Ok(Tag::ANY | Tag::EXTERN)) && !matches!(value, Js::Null)
}

pub async fn value<H>(store: &mut Store<'_, H>, decoded: Decoded) -> Result<Value, Error>
where
    H: Host,
{
    match decoded {
        Decoded::Value(v) => Ok(v),
        Decoded::Wrap(r) => Ok(Value::Ref(Reference::InternalExtern(
            bridge::bridge_wrap(store, r).await?,
        ))),
    }
}

pub async fn prepare<'a, 'b, J>(
    call: &'a mut NativeCall<'b, J>,
    ctx: ObjectId,
    ty: NativeType,
    v: Js,
) -> Result<Operand<'a, 'b, J>, Error>
where
    J: ExtensionHost,
{
    prepare_in(call, ctx, ty, v, None).await
}

async fn prepare_in<'a, 'b, J>(
    call: &'a mut NativeCall<'b, J>,
    ctx: ObjectId,
    ty: NativeType,
    v: Js,
    staged: Option<Stage>,
) -> Result<Operand<'a, 'b, J>, Error>
where
    J: ExtensionHost,
{
    let tag = ty.exposed()?;
    let value = match (tag, v) {
        (Tag::I32, Js::Number(n)) => Value::I32(to_int32(n)),
        (Tag::F32, Js::Number(n)) => Value::F32(encode_single(n)),
        (Tag::F64, Js::Number(n)) => Value::F64(n.to_bits()),
        (Tag::I64, Js::BigInt(i)) => {
            let n = call.bigint(i).map_err(|_| Error::InvalidState)?;
            let lo = n.limbs().first().copied().unwrap_or_default();
            let hi = n.limbs().get(1).copied().unwrap_or_default();
            let bits = u64::from(lo) | (u64::from(hi) << 32);
            Value::I64(
                if n.negative() {
                    bits.wrapping_neg()
                } else {
                    bits
                }
                .cast_signed(),
            )
        }
        (Tag::I32 | Tag::I64 | Tag::F32 | Tag::F64, _) => return Err(Error::Argument),
        (_, Js::Null) if !ty.non_null() => Value::Ref(Reference::Null),
        (_, Js::Null) => return Err(Error::Argument),
        _ => {
            if let Some(decoded) = guest_ref(call, ctx, tag, v).await? {
                return Ok(Operand::ready(call, decoded));
            }
            if !matches!(tag, Tag::ANY | Tag::EXTERN) {
                return Err(Error::Argument);
            }
            let key = lookup(call, ctx, staged, v).await?;
            let source = if tag == Tag::ANY {
                Source::Host(key)
            } else {
                Source::Extern(key)
            };
            return Ok(Operand { call, source });
        }
    };
    Ok(Operand::ready(call, Decoded::Value(value)))
}

async fn guest_ref<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    tag: Tag,
    v: Js,
) -> Result<Option<Decoded>, Error>
where
    J: ExtensionHost,
{
    let gc = |value| {
        if tag == Tag::EXTERN {
            Decoded::Wrap(value)
        } else {
            Decoded::Value(Value::Ref(Reference::Eq(value)))
        }
    };
    if let Js::Number(n) = v
        && matches!(tag, Tag::ANY | Tag::EQ | Tag::I31 | Tag::EXTERN)
    {
        let payload = I31::from_i32(to_int32(n));
        if f64::from(payload.signed()).to_bits() == n.to_bits() {
            return Ok(Some(gc(EqRef::I31(payload))));
        }
    }
    let Some(record) = slot(call, ctx, v).await? else {
        return Ok(None);
    };
    let kind = u8::try_from(at(&[get(call, record, "kind").await?], 0)?)
        .map_err(|_| Error::InvalidState)?;
    let id = at(&[get(call, record, "id").await?], 0)?;
    Ok(match (kind, tag) {
        (FUNC, Tag::FUNC) => Some(Decoded::Value(Value::Ref(Reference::Func(FuncAddr(id))))),
        (STRUCT, Tag::ANY | Tag::EQ | Tag::EXTERN | Tag::STRUCT) => Some(gc(EqRef::Struct(id))),
        (ARRAY, Tag::ANY | Tag::EQ | Tag::EXTERN | Tag::ARRAY) => Some(gc(EqRef::Array(id))),
        _ => None,
    })
}

pub async fn length<J>(call: &mut NativeCall<'_, J>, table: ObjectId) -> Result<u32, Error>
where
    J: ExtensionHost,
{
    stored_ordinal(get(call, table, "length").await?)
}

/// A malformed persisted key or count is a protocol failure. Reserve
/// overflow for allocation of a new key.
fn stored_ordinal(raw: Js) -> Result<u32, Error> {
    at(&[raw], 0)
        .and_then(ordinal)
        .map_err(|_| Error::InvalidState)
}

async fn lookup<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    staged: Option<Stage>,
    v: Js,
) -> Result<Key, Error>
where
    J: ExtensionHost,
{
    // A Map follows relocated guest values. Its SameValueZero comparison
    // collapses the two zeros, so use a private sentinel for negative zero.
    let ordinary = if v.same_representation(Js::Number(-0.0)) {
        Js::Object(ctx)
    } else {
        v
    };
    let table = field(call, ctx, "externs").await?;
    let mut key = IndexKey::Ordinary(ordinary);
    let mut issued = 0;
    for dict in [Some(table), staged.map(|refs| refs.0)]
        .into_iter()
        .flatten()
    {
        key = IndexKey::Ordinary(ordinary);
        let Js::Object(ids) = get(call, dict, "ids").await? else {
            continue;
        };
        let (count, entry) = call.map_entry(ids, ordinary).map_err(output_fault)?;
        let payloads = maybe(get(call, dict, "payloads").await?)?;
        let extra = if let Some(map) = payloads {
            call.map_entry(map, Js::Undefined).map_err(output_fault)?.0
        } else {
            0
        };
        let count = count.checked_add(extra).ok_or(Error::InvalidState)?;
        if let Some(old) = entry {
            let (id, prior) = indexed(call, dict, old, issued, count).await?;
            if prior.same_representation(v) {
                return Ok(Key::Existing(id));
            }
            // With distinct zeros, only NaNs can legitimately share a key.
            let Js::Number(n) = v else {
                return Err(Error::InvalidState);
            };
            if !prior.same_value(v) {
                return Err(Error::InvalidState);
            }
            key = IndexKey::Payload(n.to_bits());
            if let Some(map) = payloads
                && let Some(old) = call.map_entry(map, key.parts().1).map_err(output_fault)?.1
            {
                let (id, prior) = indexed(call, dict, old, issued, count).await?;
                if !prior.same_representation(v) {
                    return Err(Error::InvalidState);
                }
                return Ok(Key::Existing(id));
            }
        }
        if dict == table {
            issued = count;
        }
    }
    let (dest, i, base) = match staged {
        Some(refs) => (refs.0, refs.len(call).await?, issued),
        None => (table, issued, 0),
    };
    // The live table and its reverse map always grow together. A stale
    // but numeric length could otherwise overwrite an earlier reference.
    if length(call, table).await? != issued {
        return Err(Error::InvalidState);
    }
    let id = base.checked_add(i).ok_or(Error::Overflow)?;
    let next = i.checked_add(1).ok_or(Error::Overflow)?;
    Ok(Key::Fresh(Append {
        dest,
        key,
        v,
        i,
        id,
        next,
    }))
}

/// Staged indices include the live prefix, whereas their forward rows start at zero.
async fn indexed<J>(
    call: &mut NativeCall<'_, J>,
    dict: ObjectId,
    old: Js,
    issued: u32,
    count: u32,
) -> Result<(u32, Js), Error>
where
    J: ExtensionHost,
{
    let id = stored_ordinal(old)?;
    let row = id.checked_sub(issued).ok_or(Error::InvalidState)?;
    if row >= count {
        return Err(Error::InvalidState);
    }
    Ok((id, get(call, dict, row).await?))
}

// Reject raw value conversions before the next getter. Wrapped imports
// keep their identity and the linker checks their types after collection.
pub async fn check_import<'a, H, J>(
    store: &mut Store<'a, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    module: &'a Module<H>,
    i: usize,
    v: Js,
) -> Result<(), Error>
where
    J: ExtensionHost,
    H: Host,
{
    let metadata = store.metadata(module)?;
    let view = *metadata.view();
    let item = view.imports.get(i).ok_or(Error::InvalidState)?.item;
    if external(call, ctx, item, v).await?.is_some() {
        return Ok(());
    }
    match item {
        Item::Func(_) if call.is_callable(v).map_err(output_fault)? => Ok(()),
        Item::Global(global) => {
            let (info, t) = declared_global(&view, global)?;
            match (info.ty(), v) {
                (ValType::I64, Js::BigInt(_))
                | (ValType::I32 | ValType::F32 | ValType::F64, Js::Number(_)) => Ok(()),
                (ValType::Ref(r), _) => {
                    // These two types can intern arbitrary host values. Wait
                    // until reentrant getters have assigned their keys.
                    if matches!(r.heap, HeapType::Any | HeapType::Extern) {
                        return if v != Js::Null || r.nullable {
                            Ok(())
                        } else {
                            Err(Error::Unlinkable)
                        };
                    }
                    let decoded = encode(call, ctx, t, v).await.map_err(import_error)?;
                    if matches!(r.heap, HeapType::Type(_)) && v != Js::Null {
                        let Decoded::Value(value) = decoded else {
                            return Err(Error::InvalidState);
                        };
                        let value = bridge::bridge_value(store, value)?;
                        store
                            .check_import_global(module, i, value)
                            .await
                            .map_err(import_error)?;
                    }
                    Ok(())
                }
                _ => Err(Error::Unlinkable),
            }
        }
        Item::Func(_) | Item::Table(_) | Item::Memory(_) | Item::Tag(_) => Err(Error::Unlinkable),
    }
}

/// Keep provisional indices and both publication tables private to this link.
pub async fn link<H, J>(
    admission: Admission<'_, '_, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    state: ObjectId,
    hidden: ObjectId,
) -> Result<Step, Error>
where
    J: ExtensionHost,
    H: Host,
{
    let view = bridge::bridge_imports(&admission);
    let pending = call.object(None).await.map_err(output_fault)?;
    let mut stage = ImportStage::new(call, ctx).await?;
    let callbacks = field(stage.call, ctx, "callbacks").await?;
    let base = NonZeroU32::new(length(stage.call, callbacks).await?).ok_or(Error::InvalidState)?;
    let mut next = base;
    let mut imports = admission.collect().await?;
    for (i, import) in (0..view.imports.len()).zip(view.imports) {
        let call = &mut *stage.call;
        let value = get(call, state, ordinal(i)?).await?;
        if let Some(ext) = external(call, ctx, import.item, value).await? {
            bridge::bridge_binding(&mut imports, Binding::Store(ext))?;
        } else if let Item::Global(g) = import.item {
            let (_, t) = declared_global(&view, g)?;
            match stage.encode(t, value).await.map_err(import_error)? {
                Decoded::Value(value) => bridge::bridge_immutable(&mut imports, value)?,
                Decoded::Wrap(r) => bridge::bridge_wrapped(&mut imports, r)?,
            }
        } else {
            // Issued callbacks occupy 1..base. Check the live boundary
            // before staging the first new key. A stale host header must
            // never redirect an older instance to a different callback.
            if next == base {
                let i = base.get();
                if call.owns_index(callbacks, i).await.map_err(output_fault)?
                    || (i > 1
                        && !call
                            .owns_index(callbacks, i.saturating_sub(1))
                            .await
                            .map_err(output_fault)?)
                {
                    return Err(Error::InvalidState);
                }
            }
            let realm = callback_realm(call, ctx, obj(value)?).await?;
            let builtin = call
                .owns_index(hidden, ordinal(i)?)
                .await
                .map_err(output_fault)?;
            let record = call
                .state(&[
                    ("fn", value),
                    ("realm", Js::Object(realm)),
                    ("builtin", Js::Boolean(builtin)),
                ])
                .await
                .map_err(output_fault)?;
            put(call, pending, next.get(), Js::Object(record)).await?;
            bridge::bridge_binding(&mut imports, Binding::Host(next.get()))?;
            next = next.checked_add(1).ok_or(Error::Overflow)?;
        }
    }
    let publish = async {
        let call = &mut *stage.call;
        for i in base.get()..next.get() {
            let value = get(call, pending, i).await?;
            put(call, callbacks, i, value).await?;
        }
        put(call, callbacks, "length", Js::Number(f64::from(next.get()))).await?;
        stage.commit().await
    };
    pin!(bridge::bridge_link(imports.finish()?, pin!(publish))).await
}

async fn external<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    item: Item,
    value: Js,
) -> Result<Option<Extern>, Error>
where
    J: ExtensionHost,
{
    let Some(r) = slot(call, ctx, value).await? else {
        return Ok(None);
    };
    let got = get(call, r, "kind").await?;
    let id = size(get(call, r, "id").await?)?;
    let (expected, external) = match item {
        Item::Func(_) => (FUNC, Extern::Func(FuncAddr(id))),
        Item::Global(_) => (GLOBAL, Extern::Global(GlobalAddr(id))),
        Item::Memory(_) => (MEMORY, Extern::Memory(MemoryAddr(id))),
        Item::Table(_) => (TABLE, Extern::Table(TableAddr(id))),
        Item::Tag(_) => (TAG, Extern::Tag(TagId(id))),
    };
    Ok((got == Js::Number(f64::from(expected))).then_some(external))
}

// WebAssembly JS API §5.6 uses the callback's associated realm. Following
// a proxy's target here would reject revoked proxies during import.
async fn callback_realm<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    function: ObjectId,
) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
{
    let error = call
        .associated_intrinsic_by_id(function, Intrinsic::TypeError)
        .map_err(output_fault)?;
    if error == field(call, ctx, "TypeError").await? {
        return Ok(ctx);
    }
    let realm = call.object_in(function, None).await.map_err(output_fault)?;
    for (name, intrinsic) in [
        ("Object", Intrinsic::Object),
        ("objectPrototype", Intrinsic::ObjectPrototype),
        ("Error", Intrinsic::Error),
        ("errorPrototype", Intrinsic::ErrorPrototype),
        ("TypeError", Intrinsic::TypeError),
        ("apply", Intrinsic::ReflectApply),
        ("asIntN", Intrinsic::BigIntAsIntN),
        ("toNumber", Intrinsic::MathMax),
        ("get", Intrinsic::ReflectGet),
        ("Array", Intrinsic::Array),
        ("functionPrototype", Intrinsic::FunctionPrototype),
    ] {
        let id = call
            .associated_intrinsic_by_id(function, intrinsic)
            .map_err(output_fault)?;
        put(call, realm, name, Js::Object(id)).await?;
    }
    Ok(realm)
}

pub const fn obj(value: Js) -> Result<ObjectId, Error> {
    if let Js::Object(id) = value {
        Ok(id)
    } else {
        Err(Error::InvalidState)
    }
}

pub fn size(value: Js) -> Result<usize, Error> {
    usize::try_from(integer(&value)?).map_err(|_| Error::InvalidState)
}

fn import_error(e: Error) -> Error {
    if e == Error::Argument {
        Error::Unlinkable
    } else {
        e
    }
}
