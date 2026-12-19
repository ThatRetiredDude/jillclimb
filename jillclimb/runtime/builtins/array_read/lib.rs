//! Indexed reads for array methods. A sparse traversal performs `HasProperty`
//! before Get. Both operations can suspend on an exotic prototype.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection};
use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Batch, Heap, HeapHost, PendingGetter, PropertyRead};
use jillclimb_object_receiver::{Presence, Receiver};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

type Suspended<T, R> = CallStep<(PendingGetter<T>, R)>;

/// A primitive receiver stays private until an accessor can observe it.
pub enum Destination<'a, 'heap, H: HeapHost> {
    Live(&'a mut Heap<H>),
    Private(&'a mut Batch<'heap, H>),
}

impl<H: HeapHost> Destination<'_, '_, H> {
    pub fn heap(&mut self) -> &mut Heap<H> {
        match self {
            Self::Live(heap) => heap,
            Self::Private(batch) => batch,
        }
    }

    /// When a read or write can invoke guest code the staged box must
    /// survive the call. Completing without a call still rolls it back.
    pub fn suspend<T, R>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        step: CallStep<R>,
        state: T,
    ) -> Result<Suspended<T, R>, Fault<H::Error>>
    where
        T: Copy,
        R: Copy,
    {
        if let CallStep::Complete(outcome) = step {
            if matches!(self, Self::Private(_)) {
                budget.check(host)?;
            }
            return Ok(CallStep::Complete(outcome));
        }
        let pending = self.capture(host, budget, state)?;
        Ok(step.map_resume(|resume| (pending, resume)))
    }

    fn capture<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        state: T,
    ) -> Result<PendingGetter<T>, Fault<H::Error>> {
        match self {
            Self::Live(heap) => heap.suspend_getter(state),
            Self::Private(batch) => batch.publish_getter(host, budget, state),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Sparse,
    Dense,
}

#[derive(Clone, Copy, Debug)]
pub enum Step<T: Copy = ObjectId> {
    Absent,
    Value(Value),
    Invoke(CallStep<Resume<T>>),
}

/// Keep the original lookup across Has. Never retain the property owner,
/// since guest code can change the receiver's prototype or add own keys.
#[derive(Clone, Copy, Debug)]
pub struct Resume<T = ObjectId>(PendingGetter<Pending<T>>);

#[derive(Clone, Copy, Debug)]
enum Pending<T> {
    Has(T, usize),
    Get,
}

impl Resume {
    /// Check the issuing heap before inspecting an enclosing range.
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.enter(heap).map(|_| ())
    }

    /// An object read cannot expose a new primitive wrapper.
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        pin!(self.finish(host, budget, heap, value, |_| {})).await
    }
}

impl Resume<Receiver> {
    /// A traversal of a primitive must retain a box exposed by Get.
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
        exposed: &mut Receiver,
    ) -> Result<Step<Receiver>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        pin!(self.finish(host, budget, heap, value, |target| *exposed = target)).await
    }
}

impl<T: Copy + Into<Receiver>> Resume<T> {
    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
        expose: impl FnOnce(Receiver),
    ) -> Result<Step<T>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let pending = self.0.enter(heap)?;
        heap.check_payer(budget)?;
        budget.check(host)?;
        heap.check_value(value)?;
        match pending {
            Pending::Get => Ok(Step::Value(value)),
            Pending::Has(receiver, index) => {
                let Value::Boolean(present) = value else {
                    return Err(Fault::InvalidState);
                };
                if !present {
                    return Ok(Step::Absent);
                }
                let mut target = receiver.into();
                let read = pin!(get(host, budget, heap, &mut target, index)).await?;
                let next = from_get(host, budget, &mut Destination::Live(heap), read)?;
                expose(target);
                Ok(next)
            }
        }
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    mode: Mode,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(begin_in(
        host,
        budget,
        &mut Destination::Live(heap),
        object,
        index,
        mode
    ))
    .await
}

/// Moving a private primitive box publishes it exactly when a getter
/// or presence trap can observe it.
pub async fn begin_in<H>(
    host: &H,
    budget: &mut Budget,
    destination: &mut Destination<'_, '_, H>,
    object: ObjectId,
    index: usize,
    mode: Mode,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut receiver = Receiver::from(object);
    pin!(read(
        host,
        budget,
        destination,
        &mut receiver,
        index,
        mode,
        |_| object
    ))
    .await
}

/// Read through the same receiver on every iteration. A primitive box
/// can stay private until a getter or interceptor observes its identity.
pub async fn of<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: &mut Receiver,
    index: usize,
    mode: Mode,
) -> Result<Step<Receiver>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(read(
        host,
        budget,
        &mut Destination::Live(heap),
        receiver,
        index,
        mode,
        core::convert::identity
    ))
    .await
}

async fn read<H, T>(
    host: &H,
    budget: &mut Budget,
    destination: &mut Destination<'_, '_, H>,
    receiver: &mut Receiver,
    index: usize,
    mode: Mode,
    save: impl FnOnce(Receiver) -> T,
) -> Result<Step<T>, Fault<H::Error>>
where
    H: HeapHost,
    T: Copy,
{
    let heap = destination.heap();
    heap.check_payer(budget)?;
    let mut digits = [0; 20];
    let units = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    if matches!(mode, Mode::Sparse) {
        let check_receiver = if let Value::Object(object) = receiver.value() {
            // With no exotic object on the path, an ordinary descriptor
            // supplies both presence and value with no intervening effect.
            let owner = match jillclimb_access::select_named(host, budget, heap, object, units)? {
                Selection::Namespace(PropertyRead::Uninitialized) => {
                    return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
                        jillclimb_call::ErrorKind::Reference,
                    ))));
                }
                Selection::Absent | Selection::Namespace(PropertyRead::Absent) => {
                    return Ok(Step::Absent);
                }
                Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => {
                    return Ok(match Get::from_descriptor(desc) {
                        Get::Value(value) => Step::Value(value),
                        Get::Getter(callee) => Step::Invoke(CallStep::Call {
                            callee,
                            receiver: Value::Object(object),
                            args: Arguments::None,
                            resume: Resume(destination.capture(host, budget, Pending::Get)?),
                        }),
                    });
                }
                Selection::Proxy(id) | Selection::Indexed(id, _) => id,
            };
            Receiver::from(owner)
        } else {
            *receiver
        };
        let check = pin!(check_receiver.has(host, budget, heap, units)).await?;
        let CallStep::Complete(BuiltinStep::Return(present)) = check else {
            return check
                .try_map_resume(|Presence| {
                    destination
                        .capture(host, budget, Pending::Has(save(*receiver), index))
                        .map(Resume)
                })
                .map(Step::Invoke);
        };
        let Value::Boolean(present) = present else {
            return Err(Fault::InvalidState);
        };
        if !present {
            return Ok(Step::Absent);
        }
    }
    let read = pin!(receiver.get(host, budget, heap, units)).await?;
    from_get(host, budget, destination, read)
}

/// Read an element with Get alone. The continuation only awaits its value.
pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: &mut Receiver,
    index: usize,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let mut digits = [0; 20];
    let units = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    pin!(receiver.get(host, budget, heap, units)).await
}

fn from_get<H, T>(
    host: &H,
    budget: &mut Budget,
    destination: &mut Destination<'_, '_, H>,
    read: CallStep<()>,
) -> Result<Step<T>, Fault<H::Error>>
where
    H: HeapHost,
    T: Copy,
{
    if let CallStep::Complete(BuiltinStep::Return(value)) = read {
        Ok(Step::Value(value))
    } else {
        read.try_map_resume(|()| destination.capture(host, budget, Pending::Get).map(Resume))
            .map(Step::Invoke)
    }
}
