//! Typed array callback traversal with a captured range and live reads.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_visit::{Indices, Visit};
use bigint_store::BigIntHost;
use buffers::BufferHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{HeapHost, ObjectKind};
use intrinsic::TypedArrayMethod;
use length::Length;
use policy::{Fault, Resource};
use typed_index::Index;
use value::{ObjectId, Value};
use view_access::Views;

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Method {
    visit: Visit,
    reverse: bool,
}

impl Method {
    pub const fn select(method: TypedArrayMethod) -> Option<Self> {
        let visit = if matches!(method, TypedArrayMethod::Every) {
            Visit::Every
        } else if matches!(method, TypedArrayMethod::Some) {
            Visit::Some
        } else if matches!(method, TypedArrayMethod::ForEach) {
            Visit::ForEach
        } else if matches!(method, TypedArrayMethod::Find | TypedArrayMethod::FindLast) {
            Visit::Find
        } else if matches!(
            method,
            TypedArrayMethod::FindIndex | TypedArrayMethod::FindLastIndex
        ) {
            Visit::FindIndex
        } else if matches!(
            method,
            TypedArrayMethod::Reduce | TypedArrayMethod::ReduceRight
        ) {
            Visit::Reduce
        } else {
            return None;
        };
        let reverse = matches!(
            method,
            TypedArrayMethod::FindLast
                | TypedArrayMethod::FindLastIndex
                | TypedArrayMethod::ReduceRight
        );
        Some(Self { visit, reverse })
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        let Value::Object(object) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        if call.new_target.is_some()
            || !matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            return Ok(TYPE_ERROR);
        }
        let Some(length) = views.length(object)? else {
            return Ok(TYPE_ERROR);
        };
        let Value::Object(callback) = call.arg(0) else {
            return Ok(TYPE_ERROR);
        };
        if !views.heap.kind(callback)?.is_callable() {
            return Ok(TYPE_ERROR);
        }
        let scan = Scan {
            indices: Indices::new(object, length, self.reverse),
            callback,
            visit: self.visit,
            argument: call.args.get(1).copied(),
        };
        pin!(scan.next(views)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    scan: Scan,
    index: Length,
    element: Value,
}

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        let returned = match result {
            Ok(value) => value,
            Err(value) => return Ok(CallStep::Complete(BuiltinStep::Throw(value))),
        };
        let mut scan = self.scan;
        if let Some(result) = scan.visit.returned(
            views.heap,
            self.index,
            self.element,
            returned,
            &mut scan.argument,
        )? {
            return Ok(CallStep::Complete(BuiltinStep::Return(result)));
        }
        pin!(scan.next(views)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    indices: Indices,
    callback: ObjectId,
    argument: Option<Value>,
    visit: Visit,
}

impl Scan {
    async fn next<H>(
        mut self,
        views: &mut Views<'_, H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = self.indices.object();
        while let Some(index) = self.indices.advance()? {
            // Shrinking or detaching in a callback can remove the next
            // element. It still contributes an undefined value.
            let value = pin!(views.get(object, Index::At(index.get())))
                .await?
                .unwrap_or(Value::Undefined);
            if let Some((receiver, args)) =
                self.visit
                    .arguments(object, index, value, &mut self.argument)
            {
                return Ok(CallStep::Call {
                    callee: self.callback,
                    receiver,
                    args,
                    resume: Resume {
                        scan: self,
                        index,
                        element: value,
                    },
                });
            }
        }
        Ok(CallStep::Complete(self.visit.finish(self.argument)))
    }
}
