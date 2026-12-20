//! Exact streaming arithmetic for `Math.sumPrecise`.
#![no_std]

use core::pin::pin;

use jillclimb_binary_round::Magnitude;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_iterator_record::{Acquisition, Progress, Record};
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
        self.push(number);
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

    fn push(&mut self, number: f64) {
        self.count = self.count.saturating_add(1);
        if !number.is_finite() {
            self.special += number;
        } else if self.special.is_finite() && number.to_bits() != (-0.0_f64).to_bits() {
            self.special = 0.0;
            self.accumulate(number);
        }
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
    owner: PendingGetter<()>,
    stage: Stage,
}

impl Resume {
    pub const fn preserves_throw(&self) -> bool {
        matches!(&self.stage, Stage::Close(_, next) if next.preserves_throw())
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Open(jillclimb_iterator_record::Opening),
    Close(Window, jillclimb_iterator_record::Closing),
    Prepare(Record, f64),
    Iterator(Record, Option<Partial>, jillclimb_iterator_record::Resume),
}

/// Closing retains the window shape but no longer needs the partial sum.
#[derive(Clone, Copy, Debug)]
enum Window {
    Empty,
    Allocated,
}

impl Window {
    const fn len(self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Allocated => REGISTERS,
        }
    }
}

/// Store each integer word in two exact, finite Numbers. These scratch
/// registers are private to the native frame and contain no guest handles.
#[derive(Clone, Copy, Debug)]
struct Partial {
    count: u64,
    special: f64,
}

impl Partial {
    fn store(sum: &Sum, registers: &mut [Value; REGISTERS]) -> Self {
        let (pairs, _) = registers.as_chunks_mut::<2>();
        for (pair, word) in pairs.iter_mut().zip(&sum.words) {
            let [lo0, lo1, lo2, lo3, hi0, hi1, hi2, hi3] = word.to_le_bytes();
            let low = u32::from_le_bytes([lo0, lo1, lo2, lo3]);
            let high = u32::from_le_bytes([hi0, hi1, hi2, hi3]);
            *pair = [
                Value::Number(f64::from(low)),
                Value::Number(f64::from(high)),
            ];
        }
        Self {
            count: sum.count,
            special: sum.special,
        }
    }

    fn restore<E>(self, registers: &[Value; REGISTERS], sum: &mut Sum) -> Result<(), Fault<E>> {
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() || matches!(call.arg(0), Value::Null | Value::Undefined) {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    }
    let progress = pin!(Record::open(host, budget, heap, call.arg(0))).await?;
    let step = acquire(host, budget, heap, progress)?;
    if let WorkStep::Run(CallStep::Complete(result)) = step {
        return Ok(WorkStep::Run(CallStep::Complete(result)));
    }
    let owner = heap.suspend_getter(())?;
    Ok(step.map_resume(|stage| Resume { owner, stage }))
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
    let owner = resume.owner;
    owner.enter(heap)?;
    heap.check_payer(budget)?;
    let step = convert(host, budget, heap, registers, resume.stage, result)?;
    Ok(step.map_resume(|stage| Resume { owner, stage }))
}

fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    registers: &mut [Value],
    stage: Stage,
    result: Result<Value, Value>,
) -> Result<WorkStep<Stage>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let (record, stored, progress) = match stage {
        Stage::Open(next) => {
            if !registers.is_empty() {
                return Err(Fault::Capacity);
            }
            let first = next.resume(host, budget, heap, result)?;
            return acquire(host, budget, heap, first);
        }
        Stage::Close(window, next) => {
            if registers.len() != window.len() {
                return Err(Fault::Capacity);
            }
            let step = next.resume(host, budget, heap, result)?;
            return Ok(WorkStep::Run(
                step.map_resume(|next| Stage::Close(window, next)),
            ));
        }
        Stage::Prepare(record, first) => {
            if !matches!(result, Ok(Value::Undefined)) {
                return Err(Fault::InvalidState);
            }
            let registers = registers.try_into().map_err(|_| Fault::Capacity)?;
            budget.charge(host, Resource::Fuel, 1)?;
            let mut sum = Sum::default();
            sum.push(first);
            return save(host, budget, heap, record, registers, &sum);
        }
        Stage::Iterator(record, partial, next) => {
            let stored = match partial {
                None if registers.is_empty() => None,
                None => return Err(Fault::Capacity),
                Some(saved) => Some((saved, registers.try_into().map_err(|_| Fault::Capacity)?)),
            };
            (record, stored, next.resume(host, budget, heap, result)?)
        }
    };
    advance(host, budget, heap, record, stored, progress)
}

fn acquire<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    first: Acquisition,
) -> Result<WorkStep<Stage>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = match first {
        Acquisition::Opened(record) => record
            .step(host, budget, heap)?
            .map_resume(|r| Stage::Iterator(record, None, r)),
        Acquisition::Step(step) => step.map_resume(Stage::Open),
    };
    Ok(WorkStep::Run(step))
}

fn save<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    record: Record,
    registers: &mut [Value; REGISTERS],
    sum: &Sum,
) -> Result<WorkStep<Stage>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = record.step(host, budget, heap)?;
    let saved = Partial::store(sum, registers);
    Ok(WorkStep::Run(
        step.map_resume(|r| Stage::Iterator(record, Some(saved), r)),
    ))
}

fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    record: Record,
    stored: Option<(Partial, &mut [Value; REGISTERS])>,
    progress: Progress,
) -> Result<WorkStep<Stage>, Fault<H::Error>>
where
    H: HeapHost,
{
    match progress {
        Progress::Value(value) => {
            // Iterator step failures bypass close. Only an error
            // consuming a value closes the iterator.
            let (window, error) = match stored {
                None => {
                    if let Value::Number(first) = value {
                        return Ok(WorkStep::Prepare {
                            slots: REGISTERS,
                            resume: Stage::Prepare(record, first),
                        });
                    }
                    budget.charge(host, Resource::Fuel, 1)?;
                    (Window::Empty, ErrorKind::Type)
                }
                Some((saved, registers)) => {
                    budget.charge(host, Resource::Fuel, 1)?;
                    let mut sum = Sum::default();
                    saved.restore(registers, &mut sum)?;
                    match sum.add(value) {
                        Ok(()) => return save(host, budget, heap, record, registers, &sum),
                        Err(error) => (Window::Allocated, error),
                    }
                }
            };
            let step = record.close(host, budget, heap, BuiltinStep::Error(error))?;
            Ok(WorkStep::Run(step.map_resume(|r| Stage::Close(window, r))))
        }
        Progress::Done => {
            budget.charge(host, Resource::Fuel, 1)?;
            let mut sum = Sum::default();
            if let Some((saved, registers)) = stored {
                saved.restore(registers, &mut sum)?;
            }
            let result = sum.result();
            Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
                Value::Number(result),
            ))))
        }
        Progress::Step(step) => {
            let partial = stored.map(|(saved, _)| saved);
            Ok(WorkStep::Run(
                step.map_resume(|r| Stage::Iterator(record, partial, r)),
            ))
        }
    }
}
