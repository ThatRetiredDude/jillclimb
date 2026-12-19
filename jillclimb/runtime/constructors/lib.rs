//! Test for the internal `[[Construct]]` method using only heap kinds and retained code.
#![no_std]

use jillclimb_bytecode::FunctionId;
use jillclimb_heap::{Heap, HeapHost, ProxyKind, ProxyTarget};
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::ObjectId;

/// Borrow the two inputs shared by checks during one native step.
/// A suspended guest continuation never retains this view.
pub struct Constructors<'a, C, P: ProgramHost> {
    host: &'a C,
    programs: &'a Programs<P>,
}

impl<'a, C: Cancellation, P: ProgramHost> Constructors<'a, C, P> {
    pub const fn new(host: &'a C, programs: &'a Programs<P>) -> Self {
        Self { host, programs }
    }

    pub const fn host(&self) -> &'a C {
        self.host
    }

    /// Capture one borrowed view for both initial and resumed operations.
    pub fn check<H>(
        &self,
    ) -> impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<P::Error>>
    where
        H: HeapHost,
    {
        move |budget, heap, id| is_constructor(self.host, budget, heap, self.programs, id)
    }
}

/// Determine `[[Construct]]` without looking up observable properties.
pub fn is_constructor<H, P>(
    host: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    programs: &Programs<P>,
    id: ObjectId,
) -> Result<bool, Fault<P::Error>>
where
    H: HeapHost,
    P: ProgramHost,
{
    // The two stores may use different host error types. This comparison
    // consults only the heap's payer, before spending traversal fuel.
    heap.check_payer(budget).map_err(|_| Fault::InvalidState)?;
    is_constructor_with(heap, programs, id, || {
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
    })
}

/// Snapshot validation charges the same traversal to its own work limit.
pub fn is_constructor_with<H, P, E>(
    heap: &Heap<H>,
    programs: &Programs<P>,
    mut id: ObjectId,
    mut charge: impl FnMut() -> Result<(), E>,
) -> Result<bool, E>
where
    H: HeapHost,
    P: ProgramHost,
    E: From<Fault<P::Error>>,
{
    loop {
        charge()?;
        match heap.proxy_target(id).map_err(Fault::widen::<P::Error>)? {
            ProxyTarget::Known(kind) => return Ok(kind == ProxyKind::Constructor),
            ProxyTarget::Bound(target) => {
                if target.index() >= id.index() {
                    return Err(Fault::InvalidState.into());
                }
                id = target;
            }
            ProxyTarget::Program { program, function } => {
                let meta = programs.linked_function(heap, CodeId(program), FunctionId(function))?;
                return Ok(meta.kind.is_constructor());
            }
        }
    }
}
