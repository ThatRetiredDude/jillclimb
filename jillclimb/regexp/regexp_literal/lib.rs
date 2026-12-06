//! Instantiate an owned literal without consulting a guest constructor.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bytecode::{Constant, ConstantId, Program};
use call::BuiltinStep;
use heap::{Heap, HeapHost};
use policy::{Budget, Fault};
use regexp_host::PatternHost;
use value::{ObjectId, Value};

pub async fn create<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    pattern: ConstantId,
    flags: ConstantId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
    B: AsRef<[u8]>,
{
    let Some(Constant::String(pattern)) = program.constant(pattern) else {
        return Err(Fault::InvalidState);
    };
    let Some(Constant::String(flags)) = program.constant(flags) else {
        return Err(Fault::InvalidState);
    };
    // Stage the two literal strings, the instance, its lastIndex
    // key and its property together. A failed or dropped request
    // cannot expose a partial object or keep its private strings.
    let units = pattern.len.checked_add(flags.len).ok_or(Fault::Overflow)?;
    let units = usize::try_from(units)
        .map_err(|_| Fault::Overflow)?
        .checked_add("lastIndex".len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 5, units)).await?;
    let mut batch = heap.batch();
    let source = pin!(lexical::intern_text(
        host, budget, &mut batch, program, pattern
    ))
    .await?;
    let flags = pin!(lexical::intern_text(
        host, budget, &mut batch, program, flags
    ))
    .await?;
    let result = pin!(regexp_instance::create(
        host, budget, &mut batch, source, flags
    ))
    .await?;
    budget.check(host)?;
    // Malformed cached operands are terminal. Invalid source
    // literals must already have failed during compilation.
    let BuiltinStep::Return(Value::Object(id)) = result else {
        return Err(Fault::InvalidState);
    };
    batch.commit();
    Ok(id)
}
