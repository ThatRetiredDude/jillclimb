//! Exact streaming arithmetic for `Math.sumPrecise`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_binary_round::Magnitude;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::Value;

const HIDDEN_BIT: u64 = 1 << 52;

// In units of 2^-1074 each finite term needs at most 2098 magnitude
// bits. ECMA-262 limits the input to 2^53 - 1 terms, so 34 words
// suffice for the exact sum and a sign bit even at maximum count.
const WORDS: usize = 34;
const REGISTERS: usize = 2 * WORDS;
const MAX_TERMS: u64 = (1 << 53) - 1;

/// A signed integer in two's complement, plus the ECMAScript special
/// values which have no integer representation.
pub struct Sum {
    words: [u64; WORDS],
    count: u64,
    special: f64,
}

impl Sum {
    /// Accept one iterator value without coercion. The caller must
    /// close the iterator on either error, even following a NaN.
    pub fn add(&mut self, value: Value) -> Result<(), ErrorKind> {
        if self.count >= MAX_TERMS {
            return Err(ErrorKind::Range);
        }
        let Value::Number(number) = value else {
            return Err(ErrorKind::Type);
        };
        self.count = self.count.saturating_add(1);
        if !number.is_finite() {
            self.special += number;
        } else if self.special.is_finite() && number.to_bits() != (-0.0_f64).to_bits() {
            self.special = 0.0;
            self.accumulate(number);
        }
        Ok(())
    }

    pub fn result(mut self) -> f64 {
        if self.special.is_nan() {
            return f64::NAN;
        }
        if !self.special.is_finite() || self.special.is_sign_negative() {
            return self.special;
        }

        let negative = self.words.last().is_some_and(|last| last >> 63 != 0);
        if negative {
            let mut carry = true;
            for word in &mut self.words {
                (*word, carry) = (!*word).overflowing_add(u64::from(carry));
            }
        }
        let magnitude = Magnitude::from_words(&self.words).subnormal_units();
        if negative { -magnitude } else { magnitude }
    }

    fn accumulate(&mut self, number: f64) {
        let bits = number.abs().to_bits();
        let exponent = u16::try_from(bits >> 52).unwrap_or_default();
        let mut significand = bits & (HIDDEN_BIT - 1);
        if exponent != 0 {
            significand |= HIDDEN_BIT;
        }

        let shift = exponent.saturating_sub(1);
        let first = usize::from(shift >> 6);
        let offset = u32::from(shift & 63);
        let mut term = u128::from(significand).wrapping_shl(offset);
        let negative = number.is_sign_negative();
        let mut carry = negative;
        for word in self.words.iter_mut().skip(first) {
            let low = u64::try_from(term & u128::from(u64::MAX)).unwrap_or_default();
            term >>= 64;
            let delta = if negative { !low } else { low };
            (*word, carry) = word.carrying_add(delta, carry);
        }
    }
}

impl Default for Sum {
    fn default() -> Self {
        Self {
            words: [0; WORDS],
            count: 0,
            special: -0.0,
        }
    }
}

/// Only the small iterator record and scalar state are copied into the
/// continuation. The active invocation owns its own register window.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    record: Option<Record>,
    partial: Option<Partial>,
    stage: Stage,
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Prepare(f64),
    Iterator(jillclimb_iterator_record::Resume),
}

/// Store each integer word in two exact, finite Numbers. These scratch
/// registers are private to the native frame and contain no guest handles.
#[derive(Clone, Copy, Debug)]
struct Partial {
    count: u64,
    special: f64,
}

impl Partial {
    fn store<E>(sum: &Sum, registers: &mut [Value]) -> Result<Self, Fault<E>> {
        if registers.len() != REGISTERS {
            return Err(Fault::Capacity);
        }
        let (pairs, _) = registers.as_chunks_mut::<2>();
        for (pair, word) in pairs.iter_mut().zip(&sum.words) {
            let low = u32::try_from(word & u64::from(u32::MAX)).map_err(|_| Fault::InvalidState)?;
            let high = u32::try_from(word >> 32).map_err(|_| Fault::InvalidState)?;
            *pair = [
                Value::Number(f64::from(low)),
                Value::Number(f64::from(high)),
            ];
        }
        Ok(Self {
            count: sum.count,
            special: sum.special,
        })
    }

    fn restore<E>(self, registers: &[Value], sum: &mut Sum) -> Result<(), Fault<E>> {
        if registers.len() != REGISTERS {
            return Err(Fault::Capacity);
        }
        sum.count = self.count;
        sum.special = self.special;
        let (pairs, _) = registers.as_chunks::<2>();
        for (pair, word) in pairs.iter().zip(&mut sum.words) {
            let [low, high] = pair;
            *word = Self::digit(*low)? | (Self::digit(*high)? << 32);
        }
        Ok(())
    }

    fn digit<E>(value: Value) -> Result<u64, Fault<E>> {
        let Value::Number(number) = value else {
            return Err(Fault::InvalidState);
        };
        let digit = jillclimb_binary::to_uint32(number);
        if f64::from(digit).to_bits() != number.to_bits() {
            return Err(Fault::InvalidState);
        }
        Ok(u64::from(digit))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() || matches!(call.arg(0), Value::Null | Value::Undefined) {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    }
    let progress = pin!(Record::open(host, budget, heap, call.arg(0))).await?;
    advance(host, budget, heap, &mut [], None, None, progress)
}

pub fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let progress = match resume.stage {
        Stage::Prepare(first) => {
            if !matches!(result, Ok(Value::Undefined)) || resume.partial.is_some() {
                return Err(Fault::InvalidState);
            }
            if registers.len() != REGISTERS {
                return Err(Fault::Capacity);
            }
            Progress::Value(Value::Number(first))
        }
        Stage::Iterator(iterator) => {
            let expected = if resume.partial.is_some() {
                REGISTERS
            } else {
                0
            };
            if registers.len() != expected {
                return Err(Fault::Capacity);
            }
            iterator.resume(host, budget, heap, result)?
        }
    };
    advance(
        host,
        budget,
        heap,
        registers,
        resume.record,
        resume.partial,
        progress,
    )
}

fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    registers: &mut [Value],
    mut record: Option<Record>,
    mut partial: Option<Partial>,
    mut progress: Progress,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        progress = match progress {
            Progress::Opened(next) => {
                record = Some(next);
                next.step(host, budget, heap)?
            }
            Progress::Value(value) => {
                let next = record.ok_or(Fault::InvalidState)?;
                // Empty iterators and invalid first elements need no scratch.
                if registers.is_empty()
                    && let Value::Number(first) = value
                {
                    return Ok(WorkStep::Prepare {
                        slots: REGISTERS,
                        resume: Resume {
                            record,
                            partial,
                            stage: Stage::Prepare(first),
                        },
                    });
                }
                budget.charge(host, Resource::Fuel, 1)?;
                let mut sum = Sum::default();
                if let Some(saved) = partial {
                    saved.restore(registers, &mut sum)?;
                }
                // Iterator step failures bypass close. Only an error
                // consuming a value closes the iterator.
                match sum.add(value) {
                    Ok(()) => {
                        let step = next.step(host, budget, heap)?;
                        partial = Some(Partial::store(&sum, registers)?);
                        step
                    }
                    Err(error) => next.close(host, budget, heap, BuiltinStep::Error(error))?,
                }
            }
            Progress::Done => {
                budget.charge(host, Resource::Fuel, 1)?;
                let mut sum = Sum::default();
                if let Some(saved) = partial {
                    saved.restore(registers, &mut sum)?;
                }
                let result = sum.result();
                return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
                    Value::Number(result),
                ))));
            }
            Progress::Step(step) => {
                return Ok(WorkStep::Run(step.map_resume(|iterator| Resume {
                    record,
                    partial,
                    stage: Stage::Iterator(iterator),
                })));
            }
        }
    }
}
