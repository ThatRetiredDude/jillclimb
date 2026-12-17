//! Private promise handlers for one suspension. Both identities must
//! agree on their source, linkage and opposite settlement roles.
#![no_std]

use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{Callbacks, Reactions};
use jillclimb_policy::Fault;
use jillclimb_value::{ObjectId, RealmId};

pub struct Handlers {
    pub realm: RealmId,
    pub source: ObjectId,
    pub owner: ObjectId,
    pub reject: ObjectId,
    pub output: Option<Callbacks>,
}

impl Handlers {
    /// Only one matching reaction can activate a freshly decoded pair.
    pub fn link<H>(
        heap: &mut Heap<H>,
        source: ObjectId,
        fulfilled: Option<ObjectId>,
        rejected: Option<ObjectId>,
    ) -> Result<Reactions, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let owner = fulfilled.ok_or(Fault::InvalidState)?;
        let pair = Self::read(heap, owner, false)?;
        if pair.source != source || Some(pair.reject) != rejected {
            return Err(Fault::InvalidState);
        }
        for id in [owner, pair.reject] {
            let mut kind = heap.object_at(id.index())?.ok_or(Fault::InvalidState)?;
            let ObjectKind::Await { linked, .. } = &mut kind else {
                return Err(Fault::InvalidState);
            };
            *linked = true;
            heap.set_kind(id, kind)?;
        }
        Ok(Reactions::Await {
            fulfilled: owner,
            rejected: pair.reject,
        })
    }

    /// Resolve either issued handler. No guest reference can name
    /// these slots through an ordinary heap lookup.
    pub fn active<H>(heap: &Heap<H>, handler: ObjectId) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(ObjectKind::Await { peer, rejected, .. }) = heap.object_at(handler.index())?
        else {
            return Err(Fault::InvalidState);
        };
        let owner = if rejected { peer } else { handler };
        let pair = Self::read(heap, owner, true)?;
        if rejected && pair.reject != handler {
            return Err(Fault::InvalidState);
        }
        Ok(pair)
    }

    fn read<H>(heap: &Heap<H>, owner: ObjectId, active: bool) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(ObjectKind::Await {
            source,
            peer: reject,
            rejected: false,
            linked,
            output,
        }) = heap.object_at(owner.index())?
        else {
            return Err(Fault::InvalidState);
        };
        if active != linked
            || source.index() >= owner.index()
            || owner.index() >= reject.index()
            || output.is_some_and(|pair| pair.reject.index() >= owner.index())
            || heap.object_at(reject.index())?
                != Some(ObjectKind::Await {
                    source,
                    peer: owner,
                    rejected: true,
                    linked,
                    output: None,
                })
        {
            return Err(Fault::InvalidState);
        }
        // Await creates its pair in the running context. PromiseResolve
        // can return a foreign promise with a matching constructor.
        let realm = heap.await_realm(owner)?;
        if heap.await_realm(reject)? != realm {
            return Err(Fault::InvalidState);
        }
        if let Some(callbacks) = output
            && heap.realm_of(callbacks.resolve)? != realm
        {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            realm,
            source,
            owner,
            reject,
            output,
        })
    }
}
