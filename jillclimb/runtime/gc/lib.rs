//! One iterative trace across the realm's indexed stores. Revisit the same
//! edges to rewrite them after assigning dense, order-preserving indices.
#![no_std]

use core::convert::Infallible;
use core::ops::{Deref, DerefMut};

use climb_identity::{Handoff, Identity};
use jillclimb_policy::{Budget, Cancellation, Fault, Stop};
use jillclimb_value::{
    BigIntId, BigIntSpace, IntegerIssuer, ObjectId, PropertyKey, StringId, SymbolId, Value,
};

pub use climb_identity::Issuer;

static TRACES: Issuer = Issuer::new();

pub type Result<T = ()> = core::result::Result<T, Fault<Infallible>>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Space {
    Heap,
    Environment,
    Program,
    Buffer,
    Collection,
    BigInt,
    Job,
    Suspension,
}

impl Space {
    pub const ALL: [Self; 8] = [
        Self::Heap,
        Self::Environment,
        Self::Program,
        Self::Buffer,
        Self::Collection,
        Self::BigInt,
        Self::Job,
        Self::Suspension,
    ];
    const fn ordinal(self) -> usize {
        match self {
            Self::Heap => 0,
            Self::Environment => 1,
            Self::Program => 2,
            Self::Buffer => 3,
            Self::Collection => 4,
            Self::BigInt => 5,
            Self::Job => 6,
            Self::Suspension => 7,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct GcSlot {
    state: Visit,
    link: Option<(Space, u32)>,
    child: Option<(Space, u32)>,
    sibling: Sibling,
}

// The tail is already owned. Treating it as detached lets a second
// attachment overwrite a live sibling chain or join unrelated owners.
#[derive(Clone, Copy, Default)]
enum Sibling {
    #[default]
    Detached,
    Last,
    Next(Space, u32),
}

// A pending node holds its worklist successor. After visiting the node
// the same space can hold its dense index, private until plan succeeds.
#[derive(Clone, Copy, Default)]
enum Visit {
    #[default]
    Unmarked,
    Pending(Option<(Space, u32)>),
    NeedsEdges,
    Tracing,
    Visited,
    Planned(u32),
}

impl Visit {
    const fn mapped(self, original: u32, marking: bool) -> Option<u32> {
        match self {
            Self::Unmarked => None,
            Self::Planned(index) if !marking => Some(index),
            Self::Pending(..)
            | Self::NeedsEdges
            | Self::Tracing
            | Self::Visited
            | Self::Planned(_) => Some(original),
        }
    }
}

#[derive(Clone, Copy)]
enum Binding {
    Available,
    Bound,
    // Work popped without an owner cannot be vouched for retroactively.
    Unbound,
}

/// A generator's links identify one layout of its job table.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct RequestIndices(Identity);

impl RequestIndices {
    pub const fn initial(arena: Identity) -> Self {
        Self(arena)
    }
}

impl core::fmt::Debug for RequestIndices {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("RequestIndices")
    }
}

/// One borrowed arena holds its key through relocation. Only this
/// issuer can create a key, and a plan admits each arena space once.
pub struct TraceKey {
    plan: Identity,
    space: Space,
}

impl TraceKey {
    /// A worklist pop discovers a record. Only its own arena can
    /// acknowledge that the record supplied its outgoing edges.
    pub fn visit(
        &self,
        id: u32,
        gc: &mut Gc<'_>,
        scan: impl FnOnce(&mut Gc<'_>) -> Result,
    ) -> Result {
        if !gc.marking || !self.matches(gc) {
            return Err(Fault::InvalidState);
        }
        let offset = gc.offset(self.space, id)?;
        let slot = gc.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        if !matches!(slot.state, Visit::NeedsEdges) {
            return Err(Fault::InvalidState);
        }
        // A failed scan may already have installed reverse links. Retire
        // the incomplete workspace instead of repeating those side effects.
        slot.state = Visit::Tracing;
        scan(gc)?;
        let slot = gc.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        slot.state = Visit::Visited;
        Ok(())
    }

    /// Only the traced integer table can install the destination numbering.
    pub fn integer_destination(&self, gc: &Gc<'_>) -> Result<Option<BigIntSpace>> {
        if self.space != Space::BigInt || !self.planned(gc) {
            return Err(Fault::InvalidState);
        }
        Ok(gc.integer_destination)
    }

    pub fn planned(&self, gc: &Gc<'_>) -> bool {
        !gc.marking && self.matches(gc)
    }

    fn matches(&self, gc: &Gc<'_>) -> bool {
        gc.trace == Some(self.plan)
    }
}

/// The owner stores an empty tail. Scanners and frame decoders borrow the
/// unsized view so they cannot replace an admitted plan during relocation.
pub struct Gc<'a, Tail: ?Sized = [()]> {
    integer_issuer: Option<&'static IntegerIssuer>,
    integer_source: Option<BigIntId>,
    integer_destination: Option<BigIntSpace>,
    slots: &'a mut [GcSlot],
    lengths: [usize; 8],
    starts: [usize; 8],
    head: Option<(Space, u32)>,
    marking: bool,
    cursors: Option<Handoff>,
    trace: Option<Identity>,
    requests: Option<RequestIndices>,
    bound: [Binding; Space::ALL.len()],
    cancelled: Cancel<'a>,
    work: usize,
    _tail: Tail,
}

impl<'a> Gc<'a, [(); 0]> {
    pub fn new(
        slots: &'a mut [GcSlot],
        lengths: [usize; 8],
        cancelled: &'a (dyn Fn() -> bool + Sync),
    ) -> Result<Self> {
        let mut starts = [0; 8];
        let mut total = 0usize;
        for (start, len) in starts.iter_mut().zip(lengths) {
            *start = total;
            total = total.checked_add(len).ok_or(Fault::Overflow)?;
        }
        if total != slots.len() {
            return Err(Fault::Capacity);
        }
        for slot in slots.iter_mut() {
            if cancelled() {
                return Err(Fault::Cancelled);
            }
            *slot = GcSlot::default();
        }
        Ok(Self {
            slots,
            lengths,
            starts,
            integer_issuer: None,
            integer_source: None,
            integer_destination: None,
            head: None,
            marking: true,
            cursors: None,
            trace: None,
            requests: None,
            bound: [Binding::Available; Space::ALL.len()],
            cancelled: Cancel(cancelled),
            work: total,
            _tail: [],
        })
    }

    /// Use a host-resident issuer for traces crossing interpreter images.
    pub fn with_issuer(
        issuer: &'static Issuer,
        slots: &'a mut [GcSlot],
        lengths: [usize; 8],
        cancelled: &'a (dyn Fn() -> bool + Sync),
    ) -> Result<Self> {
        let mut gc = Self::new(slots, lengths, cancelled)?;
        gc.trace = Some(issuer.issue().ok_or(Fault::Overflow)?);
        Ok(gc)
    }
}

impl<'a> Deref for Gc<'a, [(); 0]> {
    type Target = Gc<'a>;

    fn deref(&self) -> &Self::Target {
        self
    }
}

impl DerefMut for Gc<'_, [(); 0]> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self
    }
}

impl Gc<'_> {
    pub fn cancellation(&self) -> &impl Cancellation {
        &self.cancelled
    }

    /// Only relocated continuations may use the new heap indices. The
    /// frame walk precedes heap compaction, so both need the same handoff.
    pub fn cursor_owner(&mut self, owner: Identity) -> Result<Identity> {
        let cursors = match self.cursors {
            Some(cursors) if cursors.origin() == owner => cursors,
            Some(_) => return Err(Fault::InvalidState),
            None => {
                let cursors = Handoff::new(owner).ok_or(Fault::Overflow)?;
                self.cursors = Some(cursors);
                cursors
            }
        };
        if self.marking {
            Ok(owner)
        } else {
            Ok(cursors.current())
        }
    }

    /// Check before marking roots on behalf of a table that must bind next.
    pub fn check_bind(&self, space: Space, len: usize) -> Result {
        let index = space.ordinal();
        if !self.marking
            || !matches!(self.bound.get(index), Some(Binding::Available))
            || self.lengths.get(index) != Some(&len)
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Distinguish even equal extents from two arenas on the same meter.
    /// Allocate one identity per collection, independent of the number
    /// of stores that must hold exclusive borrows during the trace.
    pub fn bind(&mut self, space: Space, len: usize) -> Result<TraceKey> {
        if space == Space::Job {
            return self.bind_jobs(len, None);
        }
        if space == Space::BigInt {
            return self.bind_integers(len, None);
        }
        self.bind_space(space, len)
    }

    fn bind_space(&mut self, space: Space, len: usize) -> Result<TraceKey> {
        self.check_bind(space, len)?;
        let bound = self
            .bound
            .get_mut(space.ordinal())
            .ok_or(Fault::InvalidState)?;
        let key = match self.trace {
            Some(key) => key,
            None => TRACES.issue().ok_or(Fault::Overflow)?,
        };
        self.trace = Some(key);
        *bound = Binding::Bound;
        Ok(TraceKey { plan: key, space })
    }

    /// A generator's request links live outside the job rows. Associate
    /// them even if the caller visits a root before binding the queue.
    pub fn request_links(&mut self, indices: RequestIndices) -> Result<RequestIndices> {
        let bound = self
            .bound
            .get(Space::Job.ordinal())
            .ok_or(Fault::InvalidState)?;
        if self.marking && self.requests.is_none() && matches!(bound, Binding::Available) {
            self.requests = Some(indices);
        }
        if self.requests != Some(indices) {
            return Err(Fault::InvalidState);
        }
        // Every plan binds at most one job table. Its fresh identity
        // names the dense layout without issuing another serial.
        if self.marking {
            Ok(indices)
        } else {
            self.trace.map(RequestIndices).ok_or(Fault::InvalidState)
        }
    }

    /// An earlier root and the table supplying its slots must agree.
    pub fn bind_jobs(&mut self, len: usize, indices: Option<RequestIndices>) -> Result<TraceKey> {
        if self.requests.is_some() && self.requests != indices {
            return Err(Fault::InvalidState);
        }
        let key = self.bind_space(Space::Job, len)?;
        self.requests = indices;
        Ok(key)
    }

    fn tick(&mut self) -> Result {
        self.work = self.work.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    /// Count the same work and latch even a transient cancellation while
    /// rewriting storage charged to this account.
    pub fn check_budget(&mut self, budget: &mut Budget) -> Result {
        self.tick()?;
        budget.poll(&self.cancelled).map_err(Stop::fault)
    }

    pub fn check(&mut self) -> Result {
        self.tick()?;
        self.poll()
    }

    pub fn poll(&self) -> Result {
        if self.cancelled.is_cancelled() {
            return Err(Fault::Cancelled);
        }
        Ok(())
    }

    pub const fn work(&self) -> usize {
        self.work
    }

    pub const fn marking(&self) -> bool {
        self.marking
    }

    fn offset(&self, space: Space, id: u32) -> Result<usize> {
        let id = usize::try_from(id).map_err(|_| Fault::Overflow)?;
        let i = space.ordinal();
        if id >= *self.lengths.get(i).ok_or(Fault::InvalidState)? {
            return Err(Fault::InvalidState);
        }
        self.starts
            .get(i)
            .ok_or(Fault::InvalidState)?
            .checked_add(id)
            .ok_or(Fault::Overflow)
    }

    pub fn mapped(&self, space: Space, id: u32) -> Result<Option<u32>> {
        Ok(self
            .slots
            .get(self.offset(space, id)?)
            .ok_or(Fault::Capacity)?
            .state
            .mapped(id, self.marking))
    }

    /// Ownership sometimes runs opposite to the direction of a stored link.
    /// Register those edges before draining the mark stack.
    pub fn link(&mut self, from: Space, id: u32, to: Space, other: u32) -> Result {
        // A failed pop would strand the owner after removing it from the
        // worklist. Reject an invalid destination while the link is free.
        self.offset(to, other)?;
        let offset = self.offset(from, id)?;
        let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        if !self.marking
            || !matches!(slot.state, Visit::Unmarked | Visit::Pending(..))
            || slot.link.is_some_and(|prev| prev != (to, other))
        {
            return Err(Fault::InvalidState);
        }
        slot.link = Some((to, other));
        Ok(())
    }

    /// Attach a record before visiting its owner. A live weak table can
    /// attach its entries to unmarked keys during the trace.
    pub fn attach(&mut self, space: Space, id: u32, owner: Space, parent: u32) -> Result {
        let a = self.offset(space, id)?;
        let b = self.offset(owner, parent)?;
        if !self.marking
            || !matches!(
                self.slots.get(a).ok_or(Fault::Capacity)?.sibling,
                Sibling::Detached
            )
        {
            return Err(Fault::InvalidState);
        }
        let owner = self.slots.get_mut(b).ok_or(Fault::Capacity)?;
        if !matches!(owner.state, Visit::Unmarked | Visit::Pending(..)) {
            return Err(Fault::InvalidState);
        }
        let sibling = match owner.child.replace((space, id)) {
            Some((kind, index)) => Sibling::Next(kind, index),
            None => Sibling::Last,
        };
        self.slots.get_mut(a).ok_or(Fault::Capacity)?.sibling = sibling;
        Ok(())
    }

    pub fn index(&mut self, space: Space, id: u32) -> Result<u32> {
        self.check()?;
        let offset = self.offset(space, id)?;
        let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        if let Some(mapped) = slot.state.mapped(id, self.marking) {
            return Ok(mapped);
        }
        if !self.marking {
            return Err(Fault::InvalidState);
        }
        slot.state = Visit::Pending(self.head.replace((space, id)));
        Ok(id)
    }

    /// Discover the edge behind its owner. Even if a later poll fails,
    /// the owner stays at the head with all discovered records reachable.
    fn follow(&mut self, owner: usize, space: Space, id: u32) -> Result {
        self.check()?;
        let target = self.offset(space, id)?;
        if owner == target {
            return Ok(());
        }
        let [owner, target] = self
            .slots
            .get_disjoint_mut([owner, target])
            .map_err(|_| Fault::Capacity)?;
        let Visit::Pending(next) = &mut owner.state else {
            return Err(Fault::InvalidState);
        };
        if matches!(target.state, Visit::Unmarked) {
            target.state = Visit::Pending(next.replace((space, id)));
        }
        Ok(())
    }

    pub fn pop(&mut self) -> Result<Option<(Space, u32)>> {
        let Some((space, id)) = self.head else {
            return Ok(None);
        };
        let offset = self.offset(space, id)?;
        let slot = self.slots.get(offset).ok_or(Fault::Capacity)?;
        let mut child = slot.child;
        if let Some((to, other)) = slot.link {
            self.follow(offset, to, other)?;
        }
        while let Some((kind, index)) = child {
            let target = self.offset(kind, index)?;
            child = match self.slots.get(target).ok_or(Fault::Capacity)?.sibling {
                Sibling::Detached => return Err(Fault::InvalidState),
                Sibling::Last => None,
                Sibling::Next(kind, index) => Some((kind, index)),
            };
            self.follow(offset, kind, index)?;
        }
        let bound = self
            .bound
            .get_mut(space.ordinal())
            .ok_or(Fault::InvalidState)?;
        let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        let Visit::Pending(next) = slot.state else {
            return Err(Fault::InvalidState);
        };
        slot.state = match bound {
            // Integer rows have no outgoing edges.
            Binding::Bound if space != Space::BigInt => Visit::NeedsEdges,
            Binding::Bound => Visit::Visited,
            Binding::Available | Binding::Unbound if space == Space::BigInt => {
                // Zero has no owner. Leave nonzero rows pending so the
                // caller can register their table before draining them.
                if id != BigIntId::ZERO.index() {
                    return Err(Fault::InvalidState);
                }
                Visit::Visited
            }
            Binding::Available | Binding::Unbound => {
                *bound = Binding::Unbound;
                Visit::Visited
            }
        };
        self.head = next;
        Ok(Some((space, id)))
    }

    pub fn plan(&mut self) -> Result {
        if self.requests.is_some()
            && !matches!(self.bound.get(Space::Job.ordinal()), Some(Binding::Bound))
        {
            return Err(Fault::InvalidState);
        }
        if !self.marking || self.head.is_some() {
            return Err(Fault::InvalidState);
        }
        for (start, len) in self.starts.into_iter().zip(self.lengths) {
            let end = start.checked_add(len).ok_or(Fault::Overflow)?;
            let mut next = 0u32;
            for offset in start..end {
                self.check()?;
                let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
                match slot.state {
                    Visit::Unmarked => {}
                    Visit::Pending(..) | Visit::NeedsEdges | Visit::Tracing => {
                        return Err(Fault::InvalidState);
                    }
                    Visit::Visited | Visit::Planned(_) => {
                        slot.state = Visit::Planned(next);
                        next = next.checked_add(1).ok_or(Fault::Overflow)?;
                    }
                }
            }
        }
        if let Some(issuer) = self.integer_issuer {
            let last = self
                .lengths
                .get(Space::BigInt.ordinal())
                .and_then(|len| len.checked_sub(1))
                .ok_or(Fault::InvalidState)?;
            let last = u32::try_from(last).map_err(|_| Fault::Overflow)?;
            let offset = self.offset(Space::BigInt, last)?;
            let state = &self.slots.get(offset).ok_or(Fault::Capacity)?.state;
            if !matches!(state, Visit::Planned(index) if *index == last) {
                self.integer_destination = Some(issuer.issue().ok_or(Fault::Overflow)?);
            }
        }
        self.marking = false;
        Ok(())
    }

    pub fn object(&mut self, id: ObjectId) -> Result<ObjectId> {
        Ok(ObjectId::new(self.index(Space::Heap, id.index())?))
    }

    pub fn string(&mut self, id: StringId) -> Result<StringId> {
        if jillclimb_string_unit::get(id).is_some() {
            return Ok(id);
        }
        Ok(StringId::new(self.index(Space::Heap, id.index())?))
    }

    pub fn symbol(&mut self, id: SymbolId) -> Result<SymbolId> {
        Ok(SymbolId::new(self.index(Space::Heap, id.index())?))
    }

    /// Roots may be visited before the table. Reconcile their numbering
    /// when the table joins the trace, before publishing any relocation.
    pub fn bind_integers(&mut self, len: usize, owner: Option<BigIntSpace>) -> Result<TraceKey> {
        if (len > 1 && owner.is_none())
            || self.integer_source.is_some_and(|id| !id.belongs_to(owner))
        {
            return Err(Fault::InvalidState);
        }
        // Reserve the first dense slot for universal zero. A failed
        // cancellation poll must leave enrollment open for retry.
        self.check_bind(Space::BigInt, len)?;
        self.index(Space::BigInt, BigIntId::ZERO.index())?;
        let key = self.bind_space(Space::BigInt, len)?;
        self.integer_issuer = owner.map(BigIntSpace::issuer);
        self.integer_source = owner.map(|owner| owner.id(1));
        Ok(key)
    }

    pub fn bigint(&mut self, id: BigIntId) -> Result<BigIntId> {
        if id != BigIntId::ZERO
            && self
                .integer_source
                .is_some_and(|source| !source.same_space(id))
        {
            return Err(Fault::InvalidState);
        }
        let index = self.index(Space::BigInt, id.index())?;
        if id != BigIntId::ZERO {
            self.integer_source = Some(id);
        }
        Ok(self.integer_destination.map_or(id, |owner| owner.id(index)))
    }

    pub fn key(&mut self, key: PropertyKey) -> Result<PropertyKey> {
        Ok(match key {
            PropertyKey::String(id) => PropertyKey::String(self.string(id)?),
            PropertyKey::Symbol(id) => PropertyKey::Symbol(self.symbol(id)?),
        })
    }

    pub fn value(&mut self, value: Value) -> Result<Value> {
        Ok(match value {
            Value::String(id) => Value::String(self.string(id)?),
            Value::Symbol(id) => Value::Symbol(self.symbol(id)?),
            Value::Object(id) => Value::Object(self.object(id)?),
            Value::BigInt(id) => Value::BigInt(self.bigint(id)?),
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => value,
        })
    }
}

struct Cancel<'a>(&'a (dyn Fn() -> bool + Sync));

impl Cancellation for Cancel<'_> {
    fn is_cancelled(&self) -> bool {
        (self.0)()
    }
}
