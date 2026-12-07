//! Flat object internal slots shared by the heap and the interpreter.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_buffers::BufferId;
use jillclimb_collection::{CollectionId, CollectionIterator};
use jillclimb_intrinsic::Builtin;
use jillclimb_jobs::{Callbacks, Function, Promise, Requests};
use jillclimb_typed_array::{DataView, TypedArray};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObjectKind {
    Ordinary,
    ModuleNamespace {
        program: u32,
        exports: Option<u32>,
    },
    Arguments {
        mapped: bool,
    },
    Array {
        length: u32,
        writable: bool,
    },
    Builtin(Builtin),
    /// The embedder grants a service to this object in one runtime.
    /// Snapshots always restore it without a binding.
    HostFunction(Option<ExtensionId>),
    /// Host callable with the optional Annex B `[[IsHTMLDDA]]` internal slot.
    HtmlDda(Option<ExtensionId>),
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
    Date(f64),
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
        last: Option<u32>,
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
        peer: ObjectId,
        rejected: bool,
        linked: bool,
        output: Option<Callbacks>,
    },
    Generator(GeneratorState),
    AsyncGenerator(AsyncGenerator),
    Promise(Promise),
    PromiseFunction(Function),
}

impl ObjectKind {
    pub const fn is_callable(self) -> bool {
        matches!(
            self,
            Self::Builtin(_)
                | Self::IteratorUnwrap(_)
                | Self::IteratorReject(_)
                | Self::HostFunction(_)
                | Self::HtmlDda(_)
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
        matches!(self, Self::HtmlDda(_))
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

/// A suspended or completed generator cannot have queued requests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AsyncGenerator {
    SuspendedStart,
    SuspendedYield,
    Executing(Requests),
    Draining(Requests),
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActiveIterator {
    pub index: u32,
    pub iterator: ObjectId,
    pub next: Option<ObjectId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZipMode {
    Shortest,
    Longest,
    Strict,
}
