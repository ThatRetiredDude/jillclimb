//! Resumable `ArrayBuffer` and `SharedArrayBuffer` operations.
#![no_std]

use core::pin::pin;

use jillclimb_buffer_ops::Source;
use jillclimb_buffers::{BufferHost, BufferId, Buffers, Resized, TransferError};
use jillclimb_call::BuiltinStep::{Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{
    ArrayBufferMethod as Method, Builtin, Intrinsic, SharedArrayBufferMethod as Shared,
};
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_typed_array::{Buffer, Transfer};
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_buffer_ops::{Backing, Failure, Inputs, State};

const TYPE_ERROR: CallStep<Resume> = Complete(jillclimb_call::BuiltinStep::Error(ErrorKind::Type));

/// Guest calls retain only the next step and the inputs specified to
/// precede it. Backing storage is always acquired anew on resumption.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Number(Input, jillclimb_primitive::Resume),
    Maximum(Constructor, usize),
    Prototype(Buffer, jillclimb_constructor_prototype::Lookup),
    Species(Slice, jillclimb_species_constructor::Resume),
    Target(Slice),
}

enum Action {
    Return(Value),
    Convert(Input, Value),
    Maximum(Constructor, usize, ObjectId),
    Prototype(Buffer, ObjectId),
    Resize(BufferId, Buffer),
    Create(Buffer, ObjectId, Source),
    Transfer(BufferId, Option<usize>, Transfer),
    Species(Slice),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Length(Constructor, Value),
    Maximum(Constructor, usize),
    Resize(BufferId),
    Transfer(BufferId, Transfer),
    First(Slice, Value),
    Last(Slice),
}

impl Input {
    fn converted<H>(
        self,
        state: &mut State<'_, H>,
        value: Value,
    ) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        match self {
            Self::Length(ctor, options) => {
                let size = state.inputs().index(value)?;
                if let Value::Object(id) = options {
                    Ok(Action::Maximum(ctor, size, id))
                } else {
                    ctor.prepare(size, None)
                }
            }
            Self::Maximum(ctor, size) => ctor.prepare(size, Some(state.inputs().index(value)?)),
            Self::Resize(id) => {
                let n = state.inputs().index(value)?;
                let shape = state.heap.buffer_shape(state.host, state.buffers, id)?;
                let shape = if shape.is_shared() {
                    shape.grown(n)?
                } else {
                    shape.resized(n)?
                };
                Ok(Action::Resize(id, shape))
            }
            Self::Transfer(id, mode) => {
                let size = state.inputs().index(value)?;
                Ok(Action::Transfer(id, Some(size), mode))
            }
            Self::First(mut slice, end) => {
                slice.start = slice.length.clamped_index(state.inputs().integer(value)?);
                if matches!(end, Value::Undefined) {
                    slice.bound(state, slice.length.get())
                } else {
                    Ok(Action::Convert(Self::Last(slice), end))
                }
            }
            Self::Last(slice) => {
                let end = slice.length.clamped_index(state.inputs().integer(value)?);
                slice.bound(state, end)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Constructor {
    target: ObjectId,
    shared: bool,
}

impl Constructor {
    fn prepare<E>(self, size: usize, maximum: Option<usize>) -> Result<Action, Failure<E>> {
        let shape = if self.shared {
            Buffer::shared(size, maximum)?
        } else {
            Buffer::new(size, maximum)?
        };
        Ok(Action::Prototype(shape, self.target))
    }

    fn maximum<E>(self, size: usize, value: Value) -> Result<Action, Failure<E>> {
        if matches!(value, Value::Undefined) {
            self.prepare(size, None)
        } else {
            Ok(Action::Convert(Input::Maximum(self, size), value))
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Slice {
    source: ObjectId,
    start: usize,
    length: Length,
    kind: SliceKind,
}

#[derive(Clone, Copy, Debug)]
enum SliceKind {
    Ordinary,
    Shared,
    Immutable,
}

impl Slice {
    /// Relative indices use the original length, even if conversion
    /// detached or resized the source. Only the copy uses live bounds.
    fn bound<H>(mut self, state: &mut State<'_, H>, end: usize) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        self.length = Length::new(end.saturating_sub(self.start)).ok_or(Fault::InvalidState)?;
        if matches!(self.kind, SliceKind::Immutable) {
            // sliceToImmutable skips species construction and rejects any
            // loss of the requested end, even when the new length is zero.
            let source = state.inputs().buffer(Value::Object(self.source))?;
            if source.shape.is_detached() {
                return Err(Failure::Guest(ErrorKind::Type));
            }
            if source.shape.byte_length() < end {
                return Err(Failure::Guest(ErrorKind::Range));
            }
            return Ok(Action::Create(
                Buffer::immutable(self.length.get())?,
                state.heap.intrinsic(Intrinsic::ArrayBufferPrototype)?,
                Source::Slice(source.id, self.start),
            ));
        }
        Ok(Action::Species(self))
    }

    const fn is_shared(self) -> bool {
        matches!(self.kind, SliceKind::Shared)
    }

    const fn default(self) -> Intrinsic {
        if self.is_shared() {
            Intrinsic::SharedArrayBuffer
        } else {
            Intrinsic::ArrayBuffer
        }
    }

    async fn construct<H>(
        self,
        state: &mut State<'_, H>,
        step: CallStep<jillclimb_species_constructor::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        let Complete(Return(Value::Object(callee))) = step else {
            return suspend(
                state.heap,
                step.map_resume(|next| Next::Species(self, next)),
                Resume,
            );
        };
        if callee != state.heap.intrinsic(self.default())? {
            return Ok(CallStep::Forward {
                callee,
                receiver: Value::Undefined,
                new_target: Some(callee),
                args: jillclimb_call::Source::Values(Arguments::One(Value::Number(
                    self.length.number(),
                ))),
                resume: Resume(state.heap.suspend_getter(Next::Target(self))?),
            });
        }
        // The intrinsic constructor has a fixed prototype and receives
        // only the integer length. No guest code can run during allocation.
        let source = match state.inputs().buffer(Value::Object(self.source)) {
            Ok(source) => source,
            Err(error) => return Ok(Complete(error.completion()?)),
        };
        if source.shape.is_detached() {
            return Ok(TYPE_ERROR);
        }
        let n = self.length.get();
        let shape = if self.is_shared() {
            Buffer::shared(n, None)
        } else {
            Buffer::new(n, None)
        }
        .map_err(|_| Fault::InvalidState)?;
        let prototype = state.heap.intrinsic(prototype(self.is_shared()))?;
        let value =
            pin!(state.create(shape, prototype, Source::Slice(source.id, self.start))).await?;
        Ok(Complete(Return(Value::Object(value))))
    }

    async fn finish<H>(
        self,
        state: &mut State<'_, H>,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        let target = match state.inputs().buffer(value) {
            Ok(target) => target,
            Err(error) => return Ok(Complete(error.completion()?)),
        };
        let source = match state.inputs().buffer(Value::Object(self.source)) {
            Ok(source) => source,
            Err(error) => return Ok(Complete(error.completion()?)),
        };
        if target.shape.is_shared() != self.is_shared()
            || target.shape.is_detached()
            || target.shape.is_immutable()
            || state.buffers.same_block(state.host, target.id, source.id)?
            || target.shape.byte_length() < self.length.get()
            || source.shape.is_detached()
        {
            return Ok(TYPE_ERROR);
        }
        pin!(state.copy(source.id, self.start, target.id, self.length.get())).await?;
        Ok(Complete(Return(value)))
    }
}

pub async fn begin<H>(
    state: &mut State<'_, H>,
    method: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    state.budget.charge_fuel(state.host, 1).await?;
    let action = plan(state, method, call);
    pin!(advance(state, action)).await
}

pub async fn resume<H>(
    state: &mut State<'_, H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    let next = next.0.enter(state.heap)?;
    state.heap.check_buffers(state.buffers)?;
    state.budget.charge_fuel(state.host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            state.heap.check_value(error)?;
            return Ok(Complete(Throw(error)));
        }
    };
    state.heap.check_value(value)?;
    let action = match next {
        Next::Number(input, more) => {
            let step = pin!(jillclimb_primitive::resume(
                state.host,
                state.budget,
                state.heap,
                more,
                Ok(value)
            ))
            .await?;
            let Complete(Return(value)) = step else {
                return suspend(
                    state.heap,
                    step.map_resume(|more| Next::Number(input, more)),
                    Resume,
                );
            };
            input.converted(state, value)
        }
        Next::Maximum(ctor, size) => ctor.maximum(size, value),
        Next::Prototype(shape, lookup) => {
            let Some(proto) = lookup.finish(state.host, state.budget, state.heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            Ok(Action::Create(shape, proto, Source::Empty))
        }
        Next::Species(slice, more) => {
            let step = pin!(more.resume(state.host, state.budget, state.heap, Ok(value))).await?;
            return pin!(slice.construct(state, step)).await;
        }
        Next::Target(slice) => return pin!(slice.finish(state, value)).await,
    };
    pin!(advance(state, action)).await
}

/// Pair detached conversions with the heap that issued their object and
/// backing indices. Synchronous outcomes need no identity or batch check.
pub fn suspend<H, R, T>(
    heap: &mut Heap<H>,
    step: CallStep<R>,
    wrap: impl FnOnce(PendingGetter<R>) -> T,
) -> Result<CallStep<T>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
    T: Copy,
{
    let next = match step {
        Complete(outcome) => return Ok(Complete(outcome)),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let pending = heap.suspend_getter(next)?;
    Ok(step.map_resume(|_| wrap(pending)))
}

async fn advance<H>(
    state: &mut State<'_, H>,
    mut pending: Result<Action, Failure<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    loop {
        let action = match pending {
            Ok(action) => action,
            Err(error) => return Ok(Complete(error.completion()?)),
        };
        pending = match action {
            Action::Return(value) => return Ok(Complete(Return(value))),
            Action::Resize(id, shape) => {
                let result =
                    pin!(state.buffers.resize(state.host, state.budget, id, shape)).await?;
                return Ok(Complete(match result {
                    Resized::Complete => Return(Value::Undefined),
                    Resized::Outgrown => jillclimb_call::BuiltinStep::Error(ErrorKind::Range),
                }));
            }
            Action::Transfer(id, size, mode) => {
                let plan = match state.buffers.transfer(state.host, id, size, mode) {
                    Ok(plan) => plan,
                    Err(TransferError::Fault(fault)) => return Err(fault),
                    Err(TransferError::Shape(error)) => {
                        return Ok(Complete(Failure::from(error).completion()?));
                    }
                };
                let prototype = state.heap.intrinsic(Intrinsic::ArrayBufferPrototype)?;
                let shape = plan.shape();
                if !Buffers::<H>::addressable(shape) {
                    pin!(check_initial_block(state, shape)).await?;
                    return Ok(Complete(jillclimb_call::BuiltinStep::Error(
                        ErrorKind::Range,
                    )));
                }
                let backing = pin!(plan.prepare(state.budget)).await?;
                let object =
                    pin!(state.heap.publish_buffer(backing, Some(prototype), None)).await?;
                return Ok(Complete(Return(Value::Object(object))));
            }
            Action::Create(shape, prototype, source) => {
                // Block feasibility follows any observable prototype lookup.
                if !Buffers::<H>::addressable(shape) {
                    pin!(check_initial_block(state, shape)).await?;
                    return Ok(Complete(jillclimb_call::BuiltinStep::Error(
                        ErrorKind::Range,
                    )));
                }
                let object = pin!(state.create(shape, prototype, source)).await?;
                return Ok(Complete(Return(Value::Object(object))));
            }
            Action::Convert(input, value) => {
                let step = pin!(jillclimb_primitive::begin(
                    state.host,
                    state.budget,
                    state.heap,
                    value,
                    Hint::Number
                ))
                .await?;
                let Complete(Return(value)) = step else {
                    return suspend(
                        state.heap,
                        step.map_resume(|more| Next::Number(input, more)),
                        Resume,
                    );
                };
                input.converted(state, value)
            }
            Action::Maximum(ctor, size, options) => {
                let name = b"maxByteLength".map(u16::from);
                let step = pin!(jillclimb_proxy_trap::read_named(
                    state.host,
                    state.budget,
                    state.heap,
                    options,
                    &name
                ))
                .await?;
                let Complete(Return(value)) = step else {
                    return suspend(
                        state.heap,
                        step.map_resume(|()| Next::Maximum(ctor, size)),
                        Resume,
                    );
                };
                ctor.maximum(size, value)
            }
            Action::Prototype(shape, target) => {
                let step = pin!(jillclimb_constructor_prototype::begin(
                    state.host,
                    state.budget,
                    state.heap,
                    target,
                    prototype(shape.is_shared())
                ))
                .await?;
                match step {
                    jillclimb_constructor_prototype::Step::Ready(proto) => {
                        Ok(Action::Create(shape, proto, Source::Empty))
                    }
                    jillclimb_constructor_prototype::Step::Invoke(step) => {
                        return suspend(
                            state.heap,
                            step.map_resume(|lookup| Next::Prototype(shape, lookup)),
                            Resume,
                        );
                    }
                }
            }
            Action::Species(slice) => {
                let step = pin!(jillclimb_species_constructor::begin(
                    state.host,
                    state.budget,
                    state.heap,
                    slice.source,
                    slice.default()
                ))
                .await?;
                return pin!(slice.construct(state, step)).await;
            }
        };
    }
}

/// `AllocateArrayBuffer` creates the initial block before testing a
/// resizable maximum. Preserve failures of that request without publishing
/// the block. For shared buffers the allocation length is the maximum.
async fn check_initial_block<H>(
    state: &mut State<'_, H>,
    shape: Buffer,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    if !shape.is_shared() && !shape.is_fixed_length() && shape.byte_length() != 0 {
        let initial = Buffer::new(shape.byte_length(), None).map_err(|_| Fault::InvalidState)?;
        if Buffers::<H>::addressable(initial) {
            drop(pin!(state.buffers.prepare(state.host, state.budget, initial)).await?);
        }
    }
    state.budget.check(state.host)
}

const fn prototype(shared: bool) -> Intrinsic {
    if shared {
        Intrinsic::SharedArrayBufferPrototype
    } else {
        Intrinsic::ArrayBufferPrototype
    }
}

fn plan<H>(
    state: &mut State<'_, H>,
    method: Builtin,
    call: Call<'_>,
) -> Result<Action, Failure<H::Error>>
where
    H: HeapHost + BufferHost,
{
    let (method, shared) = if let Builtin::ArrayBuffer(method) = method {
        (method, false)
    } else if let Builtin::SharedArrayBuffer(method) = method {
        let method = match method {
            Shared::Constructor => Method::Constructor,
            Shared::Species => Method::Species,
            Shared::ByteLength => Method::ByteLength,
            Shared::Grow => Method::Resize,
            Shared::Growable => Method::Resizable,
            Shared::MaxByteLength => Method::MaxByteLength,
            Shared::Slice => Method::Slice,
        };
        (method, true)
    } else {
        return Err(Failure::Fault(Fault::InvalidState));
    };
    let first = call.arg(0);
    if method == Method::Constructor {
        let target = call.new_target.ok_or(Failure::Guest(ErrorKind::Type))?;
        let ctor = Constructor { target, shared };
        return Ok(Action::Convert(Input::Length(ctor, call.arg(1)), first));
    }
    if call.new_target.is_some() {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    if method == Method::Species {
        return Ok(Action::Return(call.receiver));
    }
    if method == Method::IsView {
        let is_view = if let Value::Object(id) = first {
            matches!(
                state.heap.kind(id)?,
                ObjectKind::DataView { .. } | ObjectKind::TypedArray { .. }
            )
        } else {
            false
        };
        return Ok(Action::Return(Value::Boolean(is_view)));
    }
    let Backing { object, id, shape } = state.inputs().buffer(call.receiver)?;
    if shape.is_shared() != shared {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    let length = Length::new(shape.byte_length()).ok_or(Fault::InvalidState)?;
    let value = match method {
        Method::ByteLength => Value::Number(length.number()),
        Method::Detached => Value::Boolean(shape.is_detached()),
        Method::Immutable => Value::Boolean(shape.is_immutable()),
        Method::MaxByteLength => {
            let max = Length::new(shape.max_byte_length()).ok_or(Fault::InvalidState)?;
            Value::Number(max.number())
        }
        Method::Resizable => Value::Boolean(!shape.is_fixed_length()),
        Method::Resize => {
            if shape.is_fixed_length() {
                return Err(Failure::Guest(ErrorKind::Type));
            }
            return Ok(Action::Convert(Input::Resize(id), first));
        }
        Method::Transfer | Method::TransferToFixedLength | Method::TransferToImmutable => {
            let mode = if method == Method::Transfer {
                Transfer::Preserve
            } else if method == Method::TransferToImmutable {
                Transfer::Immutable
            } else {
                Transfer::Fixed
            };
            if matches!(first, Value::Undefined) {
                return Ok(Action::Transfer(id, None, mode));
            }
            return Ok(Action::Convert(Input::Transfer(id, mode), first));
        }
        Method::Slice | Method::SliceToImmutable => {
            if shape.is_detached() {
                return Err(Failure::Guest(ErrorKind::Type));
            }
            let kind = if method == Method::SliceToImmutable {
                SliceKind::Immutable
            } else if shared {
                SliceKind::Shared
            } else {
                SliceKind::Ordinary
            };
            let slice = Slice {
                source: object,
                start: 0,
                length,
                kind,
            };
            return Ok(Action::Convert(Input::First(slice, call.arg(1)), first));
        }
        Method::Constructor | Method::IsView | Method::Species => {
            return Err(Failure::Fault(Fault::InvalidState));
        }
    };
    Ok(Action::Return(value))
}
