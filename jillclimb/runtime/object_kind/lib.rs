//! Flat object internal slots shared by the heap and the interpreter.
#![no_std]

use jillclimb_buffers::BufferId;
use jillclimb_collection::{CollectionId, CollectionIterator};
use jillclimb_gc::{Gc, Space};
use jillclimb_intrinsic::Builtin;
use jillclimb_jobs::{Callbacks, Function, Promise};
use jillclimb_typed_array::{DataView, TypedArray};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObjectKind<Q> {
    Ordinary,
    ModuleNamespace {
        program: u32,
    },
    Arguments {
        mapped: bool,
    },
    Array {
        length: u32,
        writable: bool,
    },
    Builtin(Builtin),
    /// The live service is private to the host function's heap slot.
    HostFunction(HostCallable, HostPlace),
    /// Dispatches through an earlier host function. Neither the context
    /// nor the method ID grants access to a service.
    HostMethod {
        binding: ObjectId,
        context: ObjectId,
        method: u32,
        constructor: bool,
        place: HostPlace,
    },
    ArrayIterator {
        array: Option<ObjectId>,
        index: usize,
        kind: ArrayIteration,
    },
    AsyncFromSync {
        iterator: ObjectId,
        // All primitives fail when called. Preserve the timing of that
        // failure without retaining a primitive that cannot be observed.
        next: Option<ObjectId>,
    },
    /// Immutable iterator record of an Iterator.from wrapper.
    WrappedIterator {
        iterator: ObjectId,
        next: Option<ObjectId>,
    },
    IteratorHelper(jillclimb_iterator_state::State),
    IteratorUnwrap(bool),
    IteratorReject(ObjectId),
    JointIterator(JointIterator),
    Function {
        program: u32,
        function: u32,
        environment: u32,
        /// Original home of a method or class, independent of its receiver.
        home: Option<ObjectId>,
    },
    BoundFunction {
        target: ObjectId,
        count: u32,
    },
    Proxy {
        kind: ProxyKind,
        slots: Option<ProxySlots>,
    },
    ProxyRevoker(Option<ObjectId>),
    Boolean(bool),
    Number(f64),
    BigInt(BigIntId),
    String(StringId),
    Symbol(SymbolId),
    StringIterator {
        string: StringId,
        index: usize,
    },
    Date(jillclimb_date::DateValue),
    DisposableStack(jillclimb_disposal::Stack),
    Temporal(jillclimb_temporal::Temporal),
    /// Years through weeks. One adjacent private slot holds days through nanoseconds.
    Duration([f64; 3]),
    DurationFormat(jillclimb_duration_style::Options),
    RegExp {
        source: StringId,
        flags: StringId,
        /// The constructor used the executing realm’s original new target.
        legacy: bool,
    },
    RegExpStringIterator {
        regexp: ObjectId,
        input: StringId,
        global: bool,
        unicode: bool,
        done: bool,
    },
    Collection(CollectionId),
    CollectionIterator(CollectionIterator),
    WeakRef(jillclimb_weak_cell::Target),
    FinalizationRegistry {
        cleanup: ObjectId,
    },
    ArrayBuffer(BufferId),
    TypedArray {
        buffer: ObjectId,
        view: TypedArray,
    },
    DataView {
        buffer: ObjectId,
        view: DataView,
    },
    DisplayNames(jillclimb_display_style::Settings),
    /// Realm-local identity for optional date and number formatter chaining.
    Intl {
        fallback: SymbolId,
    },
    Locale(StringId),
    DateTimeFormat {
        locale: StringId,
        options: jillclimb_date_style::Options,
        bound: Option<ObjectId>,
    },
    NumberFormat {
        locale: StringId,
        options: jillclimb_number_style::Options,
        bound: Option<ObjectId>,
    },
    Collator {
        options: jillclimb_collator_style::Options,
        bound: Option<ObjectId>,
    },
    PluralRules(jillclimb_number_style::PluralOptions),
    RelativeTimeFormat(jillclimb_relative_style::Options),
    FormatFunction(ObjectId),
    ListFormat(jillclimb_list_style::Format),
    Segmenter {
        granularity: StringId,
        locale: StringId,
    },
    Segments {
        segmenter: ObjectId,
        input: StringId,
    },
    SegmentIterator {
        segments: ObjectId,
        index: usize,
    },
    RawJson,
    Error,
    /// Await handlers form a private pair. The fulfilled handler owns
    /// the parked frame and any output capability. Restoration links
    /// the pair to exactly one reaction on its source Promise.
    Await {
        source: ObjectId,
        handler: AwaitHandler,
        linked: bool,
    },
    Generator(GeneratorState),
    AsyncGenerator(AsyncGenerator<Q>),
    Promise(Promise),
    PromiseFunction(Function),
}

/// Keep an issuing heap with each stored callable, in the space already
/// reserved for larger object kinds. Never serialize this process-local tag.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct HostPlace(Option<climb_identity::Identity>);

impl core::fmt::Debug for HostPlace {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HostPlace")
    }
}

impl<Q> ObjectKind<Q> {
    /// Declare the guest brand without granting access to a live service.
    pub const fn host_function(brand: HostCallable) -> Self {
        Self::HostFunction(brand, HostPlace(None))
    }

    pub const fn host_method(
        binding: ObjectId,
        context: ObjectId,
        method: u32,
        constructor: bool,
    ) -> Self {
        Self::HostMethod {
            binding,
            context,
            method,
            constructor,
            place: HostPlace(None),
        }
    }

    const fn host_place(&mut self) -> Option<&mut HostPlace> {
        if let Self::HostFunction(_, place) | Self::HostMethod { place, .. } = self {
            Some(place)
        } else {
            None
        }
    }

    pub const fn place_host(&mut self, owner: climb_identity::Identity) {
        if let Some(place) = self.host_place() {
            place.0 = Some(owner);
        }
    }

    pub fn check_place(&self, owner: Option<climb_identity::Identity>) -> bool {
        if let Self::HostFunction(_, place) | Self::HostMethod { place, .. } = self {
            owner.is_some() && place.0 == owner
        } else {
            true
        }
    }

    /// Public observations carry no issuer and no live selector.
    pub const fn declaration(mut self) -> Self {
        if let Some(place) = self.host_place() {
            place.0 = None;
        }
        self
    }

    pub const fn host_brand(&self) -> Option<HostCallable> {
        if let Self::HostFunction(brand, _) = self {
            Some(*brand)
        } else {
            None
        }
    }
}

impl<Q> ObjectKind<Q>
where
    Q: Copy,
{
    /// Trace semantic references. Adjacent captures are owned by the heap.
    pub fn gc(
        &mut self,
        gc: &mut Gc<'_>,
        requests: impl FnOnce(&mut Q, &mut Gc<'_>) -> jillclimb_gc::Result,
    ) -> jillclimb_gc::Result {
        match self {
            Self::ModuleNamespace { program } => {
                *program = gc.index(Space::Program, *program)?;
            }
            Self::HostMethod {
                binding, context, ..
            } => {
                (*binding, *context) = (gc.object(*binding)?, gc.object(*context)?);
            }
            Self::ArrayIterator { array: target, .. }
            | Self::ProxyRevoker(target)
            | Self::Collator { bound: target, .. } => optional(gc, target)?,
            Self::AsyncFromSync { iterator, next } | Self::WrappedIterator { iterator, next } => {
                *iterator = gc.object(*iterator)?;
                optional(gc, next)?;
            }
            Self::IteratorHelper(state) => trace_helper(gc, state)?,
            Self::JointIterator(joint) => {
                if let JointKind::Concat(Some(active)) = &mut joint.kind {
                    active.iterator = gc.object(active.iterator)?;
                    active.next = gc.object(active.next)?;
                }
            }
            Self::Function {
                program,
                environment,
                home,
                ..
            } => {
                *program = gc.index(Space::Program, *program)?;
                *environment = gc.index(Space::Environment, *environment)?;
                optional(gc, home)?;
            }
            Self::IteratorReject(id)
            | Self::BoundFunction { target: id, .. }
            | Self::TypedArray { buffer: id, .. }
            | Self::DataView { buffer: id, .. }
            | Self::FormatFunction(id)
            | Self::SegmentIterator { segments: id, .. } => *id = gc.object(*id)?,
            Self::Proxy { slots, .. } => {
                if let Some(slots) = slots {
                    slots.target = gc.object(slots.target)?;
                    slots.handler = gc.object(slots.handler)?;
                }
            }
            Self::BigInt(id) => *id = gc.bigint(*id)?,
            Self::String(id) | Self::StringIterator { string: id, .. } | Self::Locale(id) => {
                *id = gc.string(*id)?
            }
            Self::Symbol(id) | Self::Intl { fallback: id } => *id = gc.symbol(*id)?,
            Self::DisposableStack(stack) => stack.gc(gc)?,
            Self::RegExp {
                source: a,
                flags: b,
                ..
            }
            | Self::Segmenter {
                granularity: a,
                locale: b,
            } => {
                *a = gc.string(*a)?;
                *b = gc.string(*b)?;
            }
            Self::RegExpStringIterator {
                regexp: id, input, ..
            }
            | Self::Segments {
                segmenter: id,
                input,
            } => {
                *id = gc.object(*id)?;
                *input = gc.string(*input)?;
            }
            Self::Collection(id) => id.gc(gc)?,
            Self::CollectionIterator(cursor) => cursor.gc(gc)?,
            Self::WeakRef(target) => target.gc(gc)?,
            Self::FinalizationRegistry { cleanup } => {
                *cleanup = gc.object(*cleanup)?;
            }
            Self::ArrayBuffer(id) => id.gc(gc)?,
            Self::DateTimeFormat { locale, bound, .. }
            | Self::NumberFormat { locale, bound, .. } => {
                *locale = gc.string(*locale)?;
                optional(gc, bound)?;
            }
            Self::Await {
                source, handler, ..
            } => {
                *source = gc.object(*source)?;
                match handler {
                    AwaitHandler::Fulfill { reject, output } => {
                        *reject = gc.object(*reject)?;
                        if let Some(callbacks) = output {
                            callbacks.gc(gc)?;
                        }
                    }
                    AwaitHandler::Reject { owner } => *owner = gc.object(*owner)?,
                }
            }
            Self::AsyncGenerator(
                AsyncGenerator::Executing(queue) | AsyncGenerator::Draining(queue),
            ) => requests(queue, gc)?,
            Self::Promise(promise) => promise.gc(gc)?,
            Self::PromiseFunction(function) => function.gc(gc)?,
            Self::Ordinary
            | Self::Arguments { .. }
            | Self::Array { .. }
            | Self::Builtin(_)
            | Self::HostFunction(..)
            | Self::IteratorUnwrap(_)
            | Self::Boolean(_)
            | Self::Number(_)
            | Self::Date(_)
            | Self::Temporal(_)
            | Self::Duration(_)
            | Self::DurationFormat(_)
            | Self::DisplayNames(_)
            | Self::PluralRules(_)
            | Self::RelativeTimeFormat(_)
            | Self::ListFormat(_)
            | Self::RawJson
            | Self::Error
            | Self::Generator(_)
            | Self::AsyncGenerator(
                AsyncGenerator::SuspendedStart
                | AsyncGenerator::SuspendedYield
                | AsyncGenerator::Completed,
            ) => {}
        }
        Ok(())
    }

    pub const fn is_callable(self) -> bool {
        matches!(
            self,
            Self::Builtin(_)
                | Self::IteratorUnwrap(_)
                | Self::IteratorReject(_)
                | Self::HostFunction(..)
                | Self::HostMethod { .. }
                | Self::FormatFunction(_)
                | Self::Function { .. }
                | Self::BoundFunction { .. }
                | Self::Proxy {
                    kind: ProxyKind::Function | ProxyKind::Constructor,
                    ..
                }
                | Self::ProxyRevoker(_)
                | Self::PromiseFunction(_)
                | Self::Await { .. }
        )
    }

    /// Only the object itself can have this slot. Neither a prototype
    /// chain nor the target of a proxy confers it.
    pub const fn is_html_dda(self) -> bool {
        matches!(self.host_brand(), Some(HostCallable::HtmlDda))
    }
}

/// `ProxyCreate` installs the call and construct internal methods once.
/// Revocation clears the references without changing those methods.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProxyKind {
    Object,
    Function,
    Constructor,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxySlots {
    pub target: ObjectId,
    pub handler: ObjectId,
}

/// Guest-visible brand, independent of whether the embedder grants a service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostCallable {
    Function,
    /// Only this stable key crosses the snapshot boundary.
    Keyed(HostFunctionKey),
    /// Includes the optional Annex B `[[IsHTMLDDA]]` internal slot.
    HtmlDda,
}

/// Stable identifier for a host function across authenticated snapshots.
/// A host can implement `From<MyService> for HostFunctionKey` with fixed
/// numeric IDs. Rust's `Hash` output need not be stable across builds.
/// Give distinct capabilities distinct keys. Never reuse a key for a
/// different capability while any snapshot naming it can still be restored.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HostFunctionKey(pub u64);

/// Runtime-local selector chosen by the embedder. Never accept one from
/// source text, an imported program or a snapshot.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ExtensionId(u32);

impl ExtensionId {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }
}

/// Only the fulfillment handler owns the frame and its resolving functions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AwaitHandler {
    Fulfill {
        reject: ObjectId,
        output: Option<Callbacks>,
    },
    Reject {
        owner: ObjectId,
    },
}

/// A suspended or completed generator cannot have queued requests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AsyncGenerator<Q> {
    SuspendedStart,
    SuspendedYield,
    Executing(Q),
    Draining(Q),
    Completed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeneratorState {
    SuspendedStart,
    SuspendedYield,
    Executing,
    Completed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArrayIteration {
    Key,
    Value,
    Entry,
}

/// The input slots immediately follow this helper. A lazy concatenation
/// additionally captures its currently open iterator when suspended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JointIterator {
    pub state: GeneratorState,
    pub count: u32,
    pub kind: JointKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JointKind {
    Concat(Option<ActiveIterator>),
    Zip(ZipMode),
    Keyed(ZipMode),
}

/// A concat input that has yielded. Opening can capture an absent next
/// method, but no such capture can reach a suspended yield.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActiveIterator {
    pub index: u32,
    pub iterator: ObjectId,
    pub next: ObjectId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZipMode {
    Shortest,
    Longest,
    Strict,
}

fn optional(gc: &mut Gc<'_>, target: &mut Option<ObjectId>) -> jillclimb_gc::Result {
    if let Some(id) = target {
        *id = gc.object(*id)?;
    }
    Ok(())
}

fn trace_helper(
    gc: &mut Gc<'_>,
    state: &mut jillclimb_iterator_state::State,
) -> jillclimb_gc::Result {
    use jillclimb_iterator_state::{BufferKind, Position, Start, State, Yielded};
    match state {
        State::Suspended(cursor) => {
            cursor.iterator = gc.object(cursor.iterator)?;
            optional(gc, &mut cursor.next)?;
            match &mut cursor.position {
                Position::Start(Start::Take(_) | Start::Drop(_))
                | Position::Yielded(Yielded::Take(_) | Yielded::Dropped) => {}
                Position::Start(Start::Map(id) | Start::FlatMap(id) | Start::Filter(id))
                | Position::Yielded(Yielded::Map(id, _) | Yielded::Filter(id, _)) => {
                    *id = gc.object(*id)?;
                }
                Position::Yielded(Yielded::Inner(inner, _)) => {
                    inner.mapper = gc.object(inner.mapper)?;
                    inner.iterator = gc.object(inner.iterator)?;
                    inner.next = gc.object(inner.next)?;
                }
            }
        }
        State::Buffered(cursor) => {
            cursor.iterator = gc.object(cursor.iterator)?;
            optional(gc, &mut cursor.next)?;
            if let BufferKind::Sliding { full, tail } = &mut cursor.kind {
                *full = gc.index(Space::Heap, *full)?;
                if let Some(id) = tail {
                    *id = gc.index(Space::Heap, *id)?;
                }
            }
        }
        // The native activation also holds raw positions while a helper is
        // running. Collection must wait until it can trace them together.
        State::Executing(_) | State::Reading(_) => {
            return Err(jillclimb_policy::Fault::InvalidState);
        }
        State::Completed => {}
    }
    Ok(())
}
