//! Convert typed operands without exposing store addresses to guest code.
//! The private registry preserves wrapper identity through reentry and restore.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::SINGLE;
use jillclimb::{
    ExtensionHost, HostArguments, HostCall, HostKey, HostResult, ObjectId, Value as Js,
};
use jillclimb_binary::to_int32;
use jillclimb_extension_interface::INSTANCE;
use jillclimb_extension_metadata::FUNC;
use jillclimb_extension_operands::{
    Decoded, NON_NULL, Tag, at, brand, invoke, number, output_fault,
};
use willclimb::{Error, Reference, Value};

pub const DENY: u32 = 171;
pub const STRUCT: u8 = 107;
pub const ARRAY: u8 = 106;
const I31_MASK: u32 = 0x7fff_ffff;

pub async fn get<'k, J>(
    call: &mut HostCall<'_, J>,
    obj: ObjectId,
    key: impl Into<HostKey<'k>> + Send,
) -> Result<Js, Error>
where
    J: ExtensionHost,
{
    call.own_data(obj, key).await.map_err(output_fault)
}
pub async fn put<'k, J>(
    call: &mut HostCall<'_, J>,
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
    call: &mut HostCall<'_, J>,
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
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    input: Js,
) -> Result<Option<ObjectId>, Error>
where
    J: ExtensionHost,
{
    maybe(brand(call, ctx, input).await.map_err(output_fault)?)
}

pub async fn cached<J>(
    call: &mut HostCall<'_, J>,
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
    call: &mut HostCall<'_, J>,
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

pub const fn exposed(ty: u16) -> Result<u16, Error> {
    let tag = Tag(ty & 0x7f);
    if matches!(tag, Tag::V128 | Tag::EXN | Tag::NO_EXN) {
        Err(Error::Argument)
    } else {
        Ok(tag.0)
    }
}

/// Guest coercion runs on the VM stack in the callback's realm.
pub async fn conversion<J>(
    call: &mut HostCall<'_, J>,
    realm: ObjectId,
    ty: u16,
    value: Js,
    step: u32,
    state: Js,
) -> Result<Option<HostResult>, Error>
where
    J: ExtensionHost,
{
    let (name, args) = match Tag(exposed(ty)?) {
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
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    ty: u16,
    v: Js,
    staged: Option<ObjectId>,
) -> Result<Decoded, Error>
where
    J: ExtensionHost,
{
    let tag = Tag(exposed(ty)?);
    let value = match (tag, v) {
        (Tag::I32, Js::Number(n)) => Value::I32(to_int32(n)),
        (Tag::F32, Js::Number(n)) => Value::F32(SINGLE.encode(n)),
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
        (_, Js::Null) if ty & NON_NULL == 0 => Value::Ref(Reference::Null),
        (_, Js::Null) => return Err(Error::Argument),
        _ => {
            if let Some(r) = guest_ref(call, ctx, tag, v).await? {
                if tag == Tag::EXTERN {
                    return Ok(Decoded::Wrap(r));
                }
                Value::Ref(r)
            } else if matches!(tag, Tag::ANY | Tag::EXTERN) {
                let id = intern(call, ctx, staged, v).await?;
                Value::Ref(if tag == Tag::ANY {
                    Reference::Host(id)
                } else {
                    Reference::Extern(id)
                })
            } else {
                return Err(Error::Argument);
            }
        }
    };
    Ok(Decoded::Value(value))
}

async fn guest_ref<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    tag: Tag,
    v: Js,
) -> Result<Option<Reference>, Error>
where
    J: ExtensionHost,
{
    if let Js::Number(n) = v
        && matches!(tag, Tag::ANY | Tag::EQ | Tag::I31 | Tag::EXTERN)
    {
        let signed = (to_int32(n) << 1) >> 1;
        if f64::from(signed).to_bits() == n.to_bits() {
            return Ok(Some(Reference::I31(signed.cast_unsigned() & I31_MASK)));
        }
    }
    let Some(record) = slot(call, ctx, v).await? else {
        return Ok(None);
    };
    let kind = u8::try_from(at(&[get(call, record, "kind").await?], 0)?)
        .map_err(|_| Error::InvalidState)?;
    let id = at(&[get(call, record, "id").await?], 0)?;
    Ok(match (kind, tag) {
        (FUNC, Tag::FUNC) => Some(Reference::Func(id)),
        (STRUCT, Tag::ANY | Tag::EQ | Tag::EXTERN | Tag::STRUCT) => Some(Reference::Struct(id)),
        (ARRAY, Tag::ANY | Tag::EQ | Tag::EXTERN | Tag::ARRAY) => Some(Reference::Array(id)),
        _ => None,
    })
}

pub async fn length<J>(call: &mut HostCall<'_, J>, table: ObjectId) -> Result<u32, Error>
where
    J: ExtensionHost,
{
    let n = get(call, table, "length").await?;
    if n == Js::Undefined {
        return Ok(0);
    }
    ordinal(at(&[n], 0)?)
}

async fn intern<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    staged: Option<ObjectId>,
    v: Js,
) -> Result<u32, Error>
where
    J: ExtensionHost,
{
    // A Map follows relocated guest values. Its SameValueZero comparison
    // collapses the two zeros, so use a private sentinel for negative zero.
    let key = if v.same_value(Js::Number(-0.0)) {
        Js::Object(ctx)
    } else {
        v
    };
    let table = field(call, ctx, "externs").await?;
    for dict in [Some(table), staged].into_iter().flatten() {
        if let Js::Object(ids) = get(call, dict, "ids").await? {
            let old = call.map_get(ids, key).map_err(output_fault)?;
            if old != Js::Undefined {
                return ordinal(at(&[old], 0)?);
            }
        }
    }
    let dest = staged.unwrap_or(table);
    let i = length(call, dest).await?;
    let base = if staged.is_some() {
        length(call, table).await?
    } else {
        0
    };
    let id = base.checked_add(i).ok_or(Error::Overflow)?;
    let next = i.checked_add(1).ok_or(Error::Overflow)?;
    put(call, dest, i, v).await?;
    let ids = if let Js::Object(map) = get(call, dest, "ids").await? {
        map
    } else {
        let map = call.private_map(false).await.map_err(output_fault)?;
        put(call, dest, "ids", Js::Object(map)).await?;
        map
    };
    call.map_set(ids, key, Js::Number(f64::from(id)))
        .await
        .map_err(output_fault)?;
    put(call, dest, "length", Js::Number(f64::from(next))).await?;
    Ok(id)
}

/// Failed links must not reserve identities. Linking cannot reenter the
/// guest between assigning provisional indices and publishing them here.
pub async fn commit<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    stage: ObjectId,
) -> Result<(), Error>
where
    J: ExtensionHost,
{
    for i in 0..length(call, stage).await? {
        let v = get(call, stage, i).await?;
        intern(call, ctx, None, v).await?;
    }
    Ok(())
}
