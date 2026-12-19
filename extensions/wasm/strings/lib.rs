//! Imports from wasm:js-string operate on UTF-16, including lone surrogates.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use jillclimb::{
    ExtensionHost, HostArguments as Args, HostResume, NativeCall, NativeResult, ObjectId,
    OutputError, Value as Js,
};
use jillclimb_binary::to_uint32;
use jillclimb_extension_operands::{Tag, at, brand, field, index, number, output_fault};
use willclimb::{Error, Host, Store, Trap};

pub const FIRST: u32 = 181;
const TEST: u32 = FIRST;
const CAST: u32 = 182;
const LENGTH: u32 = 183;
const CHAR: u32 = 184;
const POINT: u32 = 185;
const CONCAT: u32 = 186;
const SUBSTRING: u32 = 187;
const EQUALS: u32 = 188;
const COMPARE: u32 = 189;
pub const FROM_ARRAY: u32 = 190;
const INTO_ARRAY: u32 = 191;
pub const LAST: u32 = INTO_ARRAY;

pub async fn install<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    global: ObjectId,
) -> Result<(), OutputError>
where
    J: ExtensionHost,
{
    let string = field(call, global, "String").await?;
    let proto = field(call, string, "prototype").await?;
    let strings = call.object(None).await?;
    for name in ["fromCharCode", "fromCodePoint"] {
        let f = field(call, string, name).await?;
        call.put(strings, name, Js::Object(f)).await?;
    }
    for name in ["charCodeAt", "codePointAt", "substring"] {
        let f = field(call, proto, name).await?;
        call.put(ctx, name, Js::Object(f)).await?;
    }
    for (name, id, arity) in [
        ("test", TEST, 1),
        ("cast", CAST, 1),
        ("length", LENGTH, 1),
        ("charCodeAt", CHAR, 2),
        ("codePointAt", POINT, 2),
        ("concat", CONCAT, 2),
        ("substring", SUBSTRING, 3),
        ("equals", EQUALS, 2),
        ("compare", COMPARE, 2),
        ("fromCharCodeArray", FROM_ARRAY, 3),
        ("intoCharCodeArray", INTO_ARRAY, 3),
    ] {
        let f = call.method(name, arity, ctx, id, false).await?;
        call.put(strings, name, Js::Object(f)).await?;
    }
    call.put(ctx, "strings", Js::Object(strings)).await
}

pub async fn dispatch<H, J>(
    store: &mut Store<'_, H>,
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    id: u32,
) -> Result<NativeResult, Error>
where
    H: Host,
    J: ExtensionHost,
{
    if let Some((_, result)) = call.resumed() {
        return Ok(match result {
            Ok(v) => NativeResult::Return(v),
            Err(v) => NativeResult::Throw(v),
        });
    }
    let arg = |i: usize| call.arguments().get(i).copied().unwrap_or(Js::Undefined);
    let (a, b, c) = (arg(0), arg(1), arg(2));
    let value = match id {
        TEST => Js::Boolean(matches!(a, Js::String(_))),
        CAST => {
            units(call, a)?;
            a
        }
        LENGTH => Js::Number(number(units(call, a)?.len())?),
        CHAR | POINT => {
            let i = unsigned(b)?;
            if index(i)? >= units(call, a)?.len() {
                return Err(Trap::ArrayBounds.into());
            }
            let key = if id == CHAR {
                "charCodeAt"
            } else {
                "codePointAt"
            };
            return string_op(call, ctx, key, a, Args::One(Js::Number(f64::from(i)))).await;
        }
        CONCAT => {
            units(call, a)?;
            units(call, b)?;
            return string_op(call, ctx, "concat", a, Args::One(b)).await;
        }
        SUBSTRING => {
            units(call, a)?;
            let (start, end) = (unsigned(b)?, unsigned(c)?);
            let args = Args::Two([
                Js::Number(f64::from(start.min(end))),
                Js::Number(f64::from(end)),
            ]);
            return string_op(call, ctx, "substring", a, args).await;
        }
        EQUALS if a == Js::Null || b == Js::Null => {
            for v in [a, b] {
                if v != Js::Null {
                    units(call, v)?;
                }
            }
            Js::Boolean(a == b)
        }
        EQUALS | COMPARE => {
            let left = units(call, a)?;
            let right = units(call, b)?;
            store
                .charge(u64::try_from(left.len().min(right.len())).map_err(|_| Error::Overflow)?)
                .await?;
            let order = left.cmp(right);
            if id == EQUALS {
                Js::Boolean(order == Ordering::Equal)
            } else {
                Js::Number(match order {
                    Ordering::Less => -1.,
                    Ordering::Equal => 0.,
                    Ordering::Greater => 1.,
                })
            }
        }
        FROM_ARRAY => {
            let slot = array_id(call, ctx, a).await?;
            let array = willclimb_engine::bridge_array(store, slot)?;
            let start = index(unsigned(b)?)?;
            let end = index(unsigned(c)?)?;
            let len = end.checked_sub(start).ok_or(Trap::ArrayBounds)?;
            let units = store.array16(array, start, len)?;
            Js::String(call.utf16(units).await.map_err(output_fault)??)
        }
        INTO_ARRAY => {
            let slot = array_id(call, ctx, b).await?;
            let array = willclimb_engine::bridge_array(store, slot)?;
            let start = index(unsigned(c)?)?;
            let units = units(call, a)?;
            store.write_array16(array, start, units).await?;
            Js::Number(number(units.len())?)
        }
        _ => return Err(Error::InvalidState),
    };
    Ok(NativeResult::Return(value))
}

fn units<'a, J>(call: &'a NativeCall<'_, J>, v: Js) -> Result<&'a [u16], Error>
where
    J: ExtensionHost,
{
    let Js::String(id) = v else {
        return Err(Trap::CastFailure.into());
    };
    call.string(id).map_err(|_| Error::InvalidState)
}

fn unsigned(v: Js) -> Result<u32, Error> {
    let Js::Number(n) = v else {
        return Err(Trap::TypeMismatch.into());
    };
    Ok(to_uint32(n))
}

async fn string_op<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    receiver: Js,
    args: Args,
) -> Result<NativeResult, Error>
where
    J: ExtensionHost,
{
    Ok(NativeResult::Call {
        callee: field(call, ctx, name).await.map_err(output_fault)?,
        receiver,
        new_target: None,
        args,
        resume: HostResume {
            step: 0,
            state: Js::Undefined,
        },
    })
}

async fn array_id<J>(call: &mut NativeCall<'_, J>, ctx: ObjectId, v: Js) -> Result<usize, Error>
where
    J: ExtensionHost,
{
    let Js::Object(slot) = brand(call, ctx, v).await.map_err(output_fault)? else {
        return Err(Trap::CastFailure.into());
    };
    if call.own_data(slot, "kind").await.map_err(output_fault)?
        != Js::Number(f64::from(Tag::ARRAY.0))
    {
        return Err(Trap::CastFailure.into());
    }
    at(&[call.own_data(slot, "id").await.map_err(output_fault)?], 0)
}
