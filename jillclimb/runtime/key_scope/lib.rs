//! Ownership of a temporary property list during one native frame step.
#![no_std]

use core::marker::PhantomData;

use jillclimb_call::CallStep;
use jillclimb_heap::{
    BuilderReply, Heap, HeapHost, KeyBuilder, KeyInquiry, KeyReply, Keys, PendingGetter,
};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::PropertyKey;

/// Handoff, resumption and abandonment must agree on the frame to retain.
/// Phases before the list is acquired can have no frame.
pub trait KeyOwner: Copy {
    fn retained(&self) -> Retained;
}

impl KeyOwner for Keys {
    fn retained(&self) -> Retained {
        Retained::new(Some(*self))
    }
}

/// A continuation reports ownership without exposing its private cursor.
pub struct Retained(Frame);

impl Retained {
    pub const fn new(keys: Option<Keys>) -> Self {
        Self(match keys {
            Some(keys) => Frame::Keys(keys),
            None => Frame::Pending(None),
        })
    }

    pub const fn inquiry(inquiry: KeyInquiry) -> Self {
        Self(Frame::Inquiry(inquiry))
    }

    pub const fn reply(reply: KeyReply) -> Self {
        Self(Frame::Reply(reply))
    }

    pub const fn building(builder: KeyBuilder) -> Self {
        Self(Frame::Building(builder))
    }

    pub const fn pending(owner: PendingGetter<()>) -> Self {
        Self(Frame::Pending(Some(owner)))
    }

    /// Validate progress before rewinding. Cleanup after admission must
    /// survive pushes, failed transfers and unpolled futures.
    fn join<H>(self, budget: &Budget, heap: &Heap<H>) -> Result<Option<Keys>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Frame::Inquiry(inquiry) => {
                inquiry.check(budget, heap)?;
                Ok(None)
            }
            Frame::Reply(reply) => {
                reply.check(budget, heap)?;
                Ok(None)
            }
            Frame::Keys(keys) => {
                keys.check_release(heap, budget)?;
                Ok(Some(keys))
            }
            Frame::Building(builder) => {
                builder.current(heap, budget)?;
                Ok(Some(builder.keys()))
            }
            Frame::Pending(owner) => {
                if let Some(owner) = owner {
                    owner.enter(heap)?;
                }
                heap.check_payer(budget)?;
                Ok(None)
            }
        }
    }

    fn claim<H>(self, budget: &Budget, heap: &mut Heap<H>) -> Result<Option<Keys>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Frame::Inquiry(inquiry) = self.0 {
            inquiry.release(budget, heap)?;
            return Ok(None);
        }
        if let Frame::Reply(reply) = self.0 {
            return reply.resume(budget, heap).map(Some);
        }
        self.join(budget, heap)
    }

    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(self.0, Frame::Pending(_)) {
            return Ok(());
        }
        if let Some(keys) = self.claim(budget, heap)? {
            keys.release(budget, heap)?;
        }
        Ok(())
    }
}

enum Frame {
    Keys(Keys),
    Reply(KeyReply),
    Inquiry(KeyInquiry),
    Building(KeyBuilder),
    Pending(Option<PendingGetter<()>>),
}

/// A suspended call can cross a guest frame or outlive a popped list.
/// Accept its cleanup obligation only after rejoining the innermost frame
/// and payer, before even an unpolled dispatcher can release it.
pub struct Pending<'a, H: HeapHost, R: KeyOwner> {
    realm: Option<(&'a mut Budget, &'a mut Heap<H>)>,
    resume: R,
}

impl<'a, H: HeapHost, R: KeyOwner> Pending<'a, H, R> {
    pub fn new(resume: R, budget: &'a mut Budget, heap: &'a mut Heap<H>) -> Self {
        let owner = resume.retained().join(budget, heap);
        Self {
            realm: owner.is_ok().then_some((budget, heap)),
            resume,
        }
    }

    /// Transfer cleanup to the delegate only after validation succeeds.
    pub fn enter(
        mut self,
        validate: impl FnOnce(&R, &mut Budget, &Heap<H>) -> Result<(), Fault<H::Error>>,
    ) -> Result<Delegate<'a, H, R>, Fault<H::Error>> {
        let (budget, heap) = self.realm.as_mut().ok_or(Fault::InvalidState)?;
        validate(&self.resume, budget, heap)?;
        let (budget, heap) = self.realm.take().ok_or(Fault::InvalidState)?;
        Ok((self.resume, budget, heap))
    }
}

impl<H: HeapHost, R: KeyOwner> Drop for Pending<'_, H, R> {
    fn drop(&mut self) {
        if let Some((budget, heap)) = self.realm.take()
            && self.resume.retained().abandon(budget, heap).is_err()
        {
            budget.invalidate();
        }
    }
}

type Delegate<'a, H, R> = (R, &'a mut Budget, &'a mut Heap<H>);

/// Guard the innermost list before acquiring any more host storage.
/// A guest call transfers ownership back to the initiating VM frame.
pub struct KeyScope<'a, H: HeapHost, R: KeyOwner = Keys> {
    resume: PhantomData<fn() -> R>,
    keys: Option<Keys>,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<'a, H: HeapHost, R: KeyOwner> KeyScope<'a, H, R> {
    /// Take ownership before a native future is first polled.
    pub fn new(
        owner: R,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        Self::guard(owner.retained(), budget, heap)
    }

    /// Start an operation with a fresh list before the first guest call.
    pub fn start(
        keys: Keys,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        Self::guard(keys.retained(), budget, heap)
    }

    fn guard(
        retained: Retained,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        let keys = retained.claim(budget, heap)?;
        Ok(Self {
            resume: PhantomData,
            keys,
            budget,
            heap,
        })
    }

    pub const fn parts(&mut self) -> (&mut Budget, &mut Heap<H>) {
        (self.budget, self.heap)
    }

    pub fn suspend(mut self, cursor: Keys) -> Result<KeyReply, Fault<H::Error>> {
        self.keys
            .ok_or(Fault::InvalidState)?
            .handoff(&cursor, self.heap)?;
        let reply = KeyReply::suspend(cursor, self.budget, self.heap)?;
        self.keys = None;
        Ok(reply)
    }

    pub fn suspend_builder(mut self, builder: KeyBuilder) -> Result<BuilderReply, Fault<H::Error>> {
        self.keys
            .ok_or(Fault::InvalidState)?
            .handoff(&builder.keys(), self.heap)?;
        let reply = BuilderReply::suspend(builder, self.budget, self.heap)?;
        self.keys = None;
        Ok(reply)
    }

    /// The resume token in a guest call must carry a copy of the
    /// cursor. All other outcomes end this list's lifetime.
    pub fn finish(
        mut self,
        step: Result<CallStep<R>, Fault<H::Error>>,
    ) -> Result<CallStep<R>, Fault<H::Error>> {
        let Some(keys) = self.keys else {
            return step;
        };
        match &step {
            Ok(CallStep::Call { resume, .. } | CallStep::Forward { resume, .. }) => {
                // Progress may differ. Both cursors must name the active
                // list. Keep the guard armed until handoff succeeds.
                let retained = resume
                    .retained()
                    .join(self.budget, self.heap)?
                    .ok_or(Fault::InvalidState)?;
                keys.handoff(&retained, self.heap)?;
                self.keys = None;
            }
            Ok(CallStep::Complete(_)) | Err(_) => {
                self.keys = None;
                keys.release(self.budget, self.heap)?;
            }
        }
        step
    }
}

impl<H: HeapHost, R: KeyOwner> Drop for KeyScope<'_, H, R> {
    fn drop(&mut self) {
        if let Some(keys) = self.keys.take()
            && keys.release(self.budget, self.heap).is_err()
        {
            self.budget.invalidate();
        }
    }
}

/// A fresh property list that does not cross a guest call. Only the
/// builder can mutate the heap or obtain the unfinished cursor.
pub struct BuildingKeys<'a, H: HeapHost> {
    host: &'a H,
    scope: KeyScope<'a, H>,
    builder: KeyBuilder,
}

impl<'a, H: HeapHost> BuildingKeys<'a, H> {
    pub fn begin(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        let builder = KeyBuilder::begin(host, budget, heap)?;
        let scope = KeyScope {
            resume: PhantomData,
            keys: Some(builder.keys()),
            budget,
            heap,
        };
        Ok(Self {
            host,
            scope,
            builder,
        })
    }

    pub const fn read(&mut self) -> (&mut Budget, &Heap<H>) {
        (self.scope.budget, self.scope.heap)
    }

    pub fn push(&mut self, key: PropertyKey) -> impl Future<Output = Result<(), Fault<H::Error>>> {
        self.builder
            .push(self.host, self.scope.budget, self.scope.heap, key)
    }

    /// Poll the original host before disarming cleanup. No intervening
    /// frame can have been opened through the shared heap borrow.
    pub fn transfer(mut self) -> Result<Keys, Fault<H::Error>> {
        self.scope.budget.check(self.host)?;
        self.scope.keys = None;
        Ok(self.builder.keys())
    }
}
