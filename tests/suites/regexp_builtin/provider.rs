//! Independent compiler and match providers in one runtime.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::error::Error;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb_bytecode::{Builder, Constant, Instruction, Layout, Register};
use jillclimb_host::{implement_storage, run, storage};
use jillclimb_interpreter::{
    Budget, CacheError, Cancellation, CompileError, CompileOptions, ExecutionError, ExtensionHost,
    Fault, GrammarAccess, Host, ImageAccess, ImageHost, Limit, LowerAccess, LowerFrame, LowerHost,
    MatchAccess, MatchFrame, MatchHost, Node, NodeHost, ParseFrame, ParseFrameHost, PatternAccess,
    PatternHost, PatternSlot, Policy, Realm, Resource, SnapshotError, Value, VerificationAccess,
    VerificationHost, VerificationSlot, compile, export_cache, import_cache,
};
use jillclimb_regexp_host::PatternExtent;
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! buffers {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;

        async fn $request(&self, count: usize) -> Result<Self::$buffer, Failure> {
            storage(count).map_err(Failure::Other)
        }
    };
}

const SOURCE: &str =
    "var pattern = /ab/g, alias = pattern; alias.test('abab') && pattern.lastIndex === 2";
const NEXT: &str = "alias === pattern && pattern.test('abab') && alias.lastIndex === 4";

// Refuse exactly one requested extent, including a growth request.
struct Nodes(Option<usize>);

impl NodeHost for Nodes {
    type Error = Refusal;
    type ParseNodes = Vec<Node>;

    async fn parse_nodes(&self, slots: usize) -> Result<Vec<Node>, Refusal> {
        request(slots, self.0 == Some(slots), Purpose::Nodes)
    }
}

struct Stack(Option<usize>);

impl ParseFrameHost for Stack {
    type Error = Refusal;
    type ParseFrames = Vec<ParseFrame>;

    async fn parse_frames(&self, slots: usize) -> Result<Vec<ParseFrame>, Refusal> {
        request(slots, self.0 == Some(slots), Purpose::Stack)
    }
}

struct Matches(bool);

impl MatchHost for Matches {
    type Error = io::Error;
    type MatchBuffer = Vec<MatchFrame>;

    async fn regexp_match(&self, count: usize) -> io::Result<Vec<MatchFrame>> {
        if self.0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        storage(count).map_err(io::Error::other)
    }
}

struct Patterns {
    limit: usize,
}

impl PatternHost for Patterns {
    type Error = TryReserveError;
    type PatternBuffer = Vec<PatternSlot>;

    async fn regexp_pattern(&self, slots: usize) -> Result<Self::PatternBuffer, Self::Error> {
        // Force a capacity overflow before allocating when refusal is enabled.
        storage(if slots > self.limit {
            usize::MAX
        } else {
            slots
        })
    }
}

/// No image, verifier or lowering request has access to the other providers.
struct Images(bool);

impl Cancellation for Images {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl ImageHost for Images {
    type Error = Refusal;
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Vec<u8>, Refusal> {
        request(bytes, self.0, Purpose::Image)
    }
}

struct Worklists(bool);

impl VerificationHost for Worklists {
    type Error = Refusal;
    type VerificationSlots = Vec<VerificationSlot>;

    async fn verification_slots(&self, count: usize) -> Result<Self::VerificationSlots, Refusal> {
        request(count, self.0, Purpose::Depths)
    }
}

struct Tasks(bool);

impl LowerHost for Tasks {
    type Error = Refusal;
    type LowerFrames = Vec<LowerFrame>;

    async fn lower_frames(&self, slots: usize) -> Result<Self::LowerFrames, Refusal> {
        request(slots, self.0, Purpose::Lowering)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    Nodes,
    Stack,
    Image,
    Depths,
    Lowering,
}

#[derive(Debug)]
struct Refusal(Purpose, TryReserveError);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("compiler storage refused")
    }
}

impl Error for Refusal {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.1)
    }
}

struct Services {
    nodes: Nodes,
    stack: Stack,
    node_selections: AtomicUsize,
    stack_selections: AtomicUsize,
    images: Images,
    worklists: Worklists,
    tasks: Tasks,
    patterns: Patterns,
    matches: Matches,
    match_selections: AtomicUsize,
    selections: AtomicUsize,
}

impl Services {
    fn new(refuse: bool) -> Self {
        Self {
            nodes: Nodes(None),
            stack: Stack(None),
            node_selections: AtomicUsize::new(0),
            stack_selections: AtomicUsize::new(0),
            images: Images(false),
            worklists: Worklists(false),
            tasks: Tasks(false),
            patterns: Patterns {
                limit: if refuse { 0 } else { usize::MAX },
            },
            matches: Matches(false),
            match_selections: AtomicUsize::new(0),
            selections: AtomicUsize::new(0),
        }
    }
}

impl Host for Services {
    type Error = Failure;

    fn cancelled(&self) -> bool {
        false
    }
}

impl GrammarAccess for Services {
    type GrammarError = Failure;
    type ParseNodes = Vec<Node>;
    type Nodes = Nodes;
    type ParseStack = Stack;

    fn node_provider(&self) -> &Nodes {
        self.node_selections.fetch_add(1, Ordering::Relaxed);
        &self.nodes
    }

    fn parse_frame_provider(&self) -> &Stack {
        self.stack_selections.fetch_add(1, Ordering::Relaxed);
        &self.stack
    }
}

impl PatternAccess for Services {
    type PatternError = Failure;
    type Patterns = Patterns;

    fn pattern_provider(&self) -> &Patterns {
        self.selections.fetch_add(1, Ordering::Relaxed);
        &self.patterns
    }
}

impl MatchAccess for Services {
    type MatchError = Failure;
    type MatchBuffer = Vec<MatchFrame>;
    type Matches = Matches;

    fn match_provider(&self) -> &Matches {
        self.match_selections.fetch_add(1, Ordering::Relaxed);
        &self.matches
    }
}

impl ImageAccess for Services {
    type CodeError = Failure;
    type BytecodeBuffer = Vec<u8>;
    type Images = Images;

    fn image_provider(&self) -> &Images {
        &self.images
    }
}

impl VerificationAccess for Services {
    type VerificationError = Failure;
    type Verification = Worklists;

    fn verification_provider(&self) -> &Worklists {
        &self.worklists
    }
}

impl LowerAccess for Services {
    type Lowering = Tasks;

    fn lowering_provider(&self) -> &Tasks {
        &self.tasks
    }
}

impl ExtensionHost for Services {}

implement_storage!(@without_code Services => buffers);

#[derive(Debug)]
enum Failure {
    Code(Refusal),
    Match(io::Error),
    Pattern(TryReserveError),
    Other(TryReserveError),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Match(error)
    }
}

impl From<Refusal> for Failure {
    fn from(error: Refusal) -> Self {
        Self::Code(error)
    }
}

impl From<TryReserveError> for Failure {
    fn from(error: TryReserveError) -> Self {
        Self::Pattern(error)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("storage refused")
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Code(error) => Some(error),
            Self::Match(error) => Some(error),
            Self::Pattern(error) | Self::Other(error) => Some(error),
        }
    }
}

fn request<T>(count: usize, refuse: bool, purpose: Purpose) -> Result<Vec<T>, Refusal>
where
    T: Default,
{
    storage(if refuse { usize::MAX } else { count }).map_err(|cause| Refusal(purpose, cause))
}

/// Compilation, cache verification and restore select the receiving provider.
/// A failure retains the distinct local cause and publishes no usable value.
#[test]
fn heterogeneous_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let options = CompileOptions::default();
        let denied = Services::new(true);
        let allowed = Services::new(false);
        let next = run(compile(&denied, NEXT, options, &policy)).unwrap();
        assert_eq!(denied.selections.load(Ordering::Relaxed), 0);
        assert!(matches!(
            run(compile(&denied, SOURCE, options, &policy)),
            Err(CompileError::Fault(Fault::Host(Failure::Pattern(_))))
        ));
        let program = run(compile(&allowed, SOURCE, options, &policy)).unwrap();
        assert!(matches!(
            run(import_cache(
                &denied,
                SOURCE,
                options,
                &policy,
                &mut export_cache(&program)
            )),
            Err(CacheError::Fault(Fault::Host(Failure::Pattern(_))))
        ));

        let restricted = Realm::new(&denied, &policy);
        assert!(matches!(
            run(restricted.execute(&program)),
            Err(ExecutionError::Fault(Fault::Host(Failure::Pattern(_))))
        ));
        let realm = Realm::new(&allowed, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            assert!(matches!(
                run(Realm::restore(
                    &denied,
                    &policy,
                    &checkpoint,
                    &mut output.input()
                )),
                Err(SnapshotError::Fault(Fault::Host(Failure::Pattern(_))))
            ));
            let receiving = Services::new(false);
            let restored = run(Realm::restore(
                &receiving,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            let selected = receiving.selections.load(Ordering::Relaxed);
            assert!(selected > 0);
            assert_eq!(run(restored.execute(&next)).unwrap(), Value::Boolean(true));
            assert!(receiving.selections.load(Ordering::Relaxed) > selected);
        }
        assert_eq!(run(realm.execute(&next)).unwrap(), Value::Boolean(true));
    }
}

/// Even selecting a provider can have effects. Admit the full reservation
/// before selecting it, and refund the reservation after a refused request.
#[test]
fn selection_requires_admission() {
    let extent = PatternExtent::for_units(1).unwrap();
    {
        let resource = Resource::MemoryBytes;
        let needed = extent.slots() * size_of::<PatternSlot>();
        for mut policy in [Policy::default(), Policy::permissive()] {
            for limit in [0, needed - 1, needed] {
                policy.set(resource, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                let denied = Services::new(true);
                let error = run(extent.reserve(&denied, &mut budget)).unwrap_err();
                if limit == needed {
                    assert!(matches!(error, Fault::Host(Failure::Pattern(_))));
                    assert_eq!(denied.selections.load(Ordering::Relaxed), 1);
                } else {
                    assert!(matches!(error, Fault::Exhausted(cause) if cause == resource));
                    assert_eq!(denied.selections.load(Ordering::Relaxed), 0);
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// Each compile request keeps its own refusal through the public API.
/// Cache import and execution need neither grammar nor lowering storage.
#[test]
fn independent_compile_failures() {
    let source = "{ let x = 5; x }";
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Services::new(false), source, options, &policy)).unwrap();
        for purpose in [
            Purpose::Nodes,
            Purpose::Stack,
            Purpose::Image,
            Purpose::Depths,
            Purpose::Lowering,
        ] {
            let mut host = Services::new(false);
            match purpose {
                Purpose::Nodes => host.nodes.0 = Some(8),
                Purpose::Stack => host.stack.0 = Some(8),
                Purpose::Image => host.images.0 = true,
                Purpose::Depths => host.worklists.0 = true,
                Purpose::Lowering => host.tasks.0 = true,
            }
            assert!(matches!(
                run(compile(&host, source, options, &policy)),
                Err(CompileError::Fault(Fault::Host(Failure::Code(Refusal(actual, _)))))
                    if actual == purpose
            ));
            let nodes = host.node_selections.load(Ordering::Relaxed);
            let frames = host.stack_selections.load(Ordering::Relaxed);
            let imported = run(import_cache(
                &host,
                source,
                options,
                &policy,
                &mut export_cache(&program),
            ));
            if matches!(purpose, Purpose::Lowering | Purpose::Nodes | Purpose::Stack) {
                let code = imported.unwrap();
                assert_eq!(
                    run(Realm::new(&host, &policy).execute(&code)).unwrap(),
                    Value::Number(5.0)
                );
            } else {
                assert!(matches!(
                    imported,
                    Err(CacheError::Fault(Fault::Host(Failure::Code(Refusal(actual, _)))))
                        if actual == purpose
                ));
            }
            assert_eq!(host.node_selections.load(Ordering::Relaxed), nodes);
            assert_eq!(host.stack_selections.load(Ordering::Relaxed), frames);
        }
    }
}

/// An emitter can own bytes without implementing verification, parsing or
/// runtime services. The verifier has a different error type and cannot
/// replace the bytecode buffer. The verified code survives duplication.
#[test]
fn emitter_and_verifier_can_be_different_types() {
    let emitter = Images(false);
    let mut verifier = Services::new(false);
    verifier.images.0 = true;
    let layout = Layout {
        registers: 1,
        instructions: 4,
        constants: 1,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let (mut builder, mut memory) = run(Builder::new(
            &emitter,
            &mut budget,
            "{ 6; }",
            CompileOptions::default(),
            layout,
        ))
        .unwrap();
        let dst = Register(0);
        let constant = builder.constant(Constant::Number(6.0)).unwrap();
        builder.emit(Instruction::EnterScope).unwrap();
        builder
            .emit(Instruction::LoadConstant { dst, constant })
            .unwrap();
        builder.emit(Instruction::LeaveScope).unwrap();
        builder.emit(Instruction::Return { src: dst }).unwrap();
        let program = run(builder.finish(&verifier, &mut memory)).unwrap();
        let (copy, charge) = run(program.duplicate(&emitter, &mut memory)).unwrap();
        assert_eq!(charge.used(Resource::MemoryBytes), 2 * program.byte_len());
        let runtime = Services::new(false);
        assert_eq!(
            run(Realm::new(&runtime, &policy).execute(&copy)).unwrap(),
            Value::Number(6.0)
        );
        drop(copy);
        drop(charge);
        drop(program);
        drop(memory);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// A zero quota must never select either grammar provider. A memory
/// limit that admits the first buffer must still gate the second service.
#[test]
fn grammar_admission() {
    let nodes = size_of::<Node>();
    let both = nodes + size_of::<ParseFrame>();
    for base in [Policy::default(), Policy::permissive()] {
        for (resource, limit, n, f) in [
            (Resource::ParseWork, 0, 0, 0),
            (Resource::MemoryBytes, 0, 0, 0),
            (Resource::MemoryBytes, nodes - 1, 0, 0),
            (Resource::MemoryBytes, nodes, 1, 0),
            (Resource::MemoryBytes, both - 1, 1, 0),
            (Resource::MemoryBytes, both, 1, 1),
        ] {
            let mut policy = base.clone();
            policy.set(resource, Limit::Finite(limit));
            let mut host = Services::new(false);
            host.stack.0 = Some(1);
            let result = run(compile(&host, "1", CompileOptions::default(), &policy));
            if f == 0 {
                assert!(
                    matches!(result, Err(CompileError::Fault(Fault::Exhausted(r))) if r == resource)
                );
            } else {
                assert!(matches!(
                    result,
                    Err(CompileError::Fault(Fault::Host(Failure::Code(Refusal(
                        Purpose::Stack,
                        _
                    )))))
                ));
            }
            assert_eq!(host.node_selections.load(Ordering::Relaxed), n);
            assert_eq!(host.stack_selections.load(Ordering::Relaxed), f);
        }
    }
}

/// Both scratch buffers must grow to parse this expression. Refusing
/// either growth retains its purpose through compilation and permits retry.
#[test]
fn grammar_growth_errors() {
    let source = "let a = ((((((((((1+2+3+4+5+6)))))))))); a * 2";
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for (nodes, stack, purpose) in [
            (Some(16), None, Purpose::Nodes),
            (None, Some(16), Purpose::Stack),
        ] {
            let mut host = Services::new(false);
            host.nodes.0 = nodes;
            host.stack.0 = stack;
            assert!(matches!(
                run(compile(&host, source, options, &policy)),
                Err(CompileError::Fault(Fault::Host(Failure::Code(Refusal(actual, _))))) if actual == purpose
            ));
            host.nodes.0 = None;
            host.stack.0 = None;
            let program = run(compile(&host, source, options, &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&host, &policy).execute(&program)).unwrap(),
                Value::Number(42.0)
            );
        }
    }
}

/// Import and idle restore must not acquire match scratch. A guest catch
/// cannot hide a denied match, and another realm can resume the same aliases.
#[test]
fn idle_patterns_use_the_receiving_match_provider() {
    let source = "var pattern = /(ab+)/g, alias = pattern; alias.lastIndex = 1";
    let next = "
        var caught = false, result;
        try { result = alias.exec('xabb'); } catch (_) { caught = true; }
        !caught && pattern === alias && pattern.lastIndex === 4 && result[1] === 'abb'
            && 'abxabb'.replace(pattern, '[$1]') === '[ab]x[abb]'
            && 'xabby'.split(pattern).join(':') === 'x:abb:y'";
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut denied = Services::new(false);
        denied.matches.0 = true;
        let allowed = Services::new(false);
        let start = run(compile(&denied, source, options, &policy)).unwrap();
        let finish = run(compile(&denied, next, options, &policy)).unwrap();
        let start = run(import_cache(
            &denied,
            source,
            options,
            &policy,
            &mut export_cache(&start),
        ))
        .unwrap();
        let realm = Realm::new(&denied, &policy);
        assert_eq!(run(realm.execute(&start)).unwrap(), Value::Number(1.0));
        assert_eq!(denied.match_selections.load(Ordering::Relaxed), 0);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let before = denied.match_selections.load(Ordering::Relaxed);
            let blocked = run(Realm::restore(
                &denied,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(denied.match_selections.load(Ordering::Relaxed), before);
            assert!(
                matches!(run(blocked.execute(&finish)), Err(ExecutionError::Fault(Fault::Host(Failure::Match(cause)))) if cause.kind() == io::ErrorKind::PermissionDenied)
            );
            assert_eq!(denied.match_selections.load(Ordering::Relaxed), before + 1);
            let resumed = run(Realm::restore(
                &allowed,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(run(resumed.execute(&finish)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Leading zeroes in a Unicode escape still count toward source and verifier
/// work. A small pattern provider suffices for every phase, including retained
/// code and live aliases in either snapshot encoding.
#[test]
fn padded_escapes_round_trip() {
    let padding = "0".repeat(4096);
    let literal = format!(r"(\u{{{padding}1F41B}})");
    let source = format!(
        r#"var pattern = /{literal}/gu, alias = pattern;
           var other = new RegExp(pattern.source, "v");
           function resume() {{ return alias.exec("🐛🐛")[1]; }}
           pattern.source.length === {} && other.source === pattern.source &&
           other.test("🐛") && resume() === "🐛" && pattern.lastIndex === 2"#,
        literal.len()
    );
    let continuation = r#"pattern === alias && resume() === "🐛" &&
        pattern.lastIndex === 4 && !other.test("x")"#;
    let options = CompileOptions::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut host = Services::new(false);
        host.patterns.limit = 64;
        let program = run(compile(&host, &source, options, &policy)).unwrap();
        let work = program.verify_work();
        assert!(work > 3 * padding.len());
        let admission = 1 + source.len() + work;
        policy.set(Resource::VerifyWork, Limit::Finite(admission - 1));
        assert!(matches!(
            run(import_cache(
                &host,
                &source,
                options,
                &policy,
                &mut export_cache(&program)
            )),
            Err(CacheError::Fault(Fault::Exhausted(Resource::VerifyWork)))
        ));
        policy.set(Resource::VerifyWork, Limit::Finite(admission));
        let imported = run(import_cache(
            &host,
            &source,
            options,
            &policy,
            &mut export_cache(&program),
        ))
        .unwrap();
        assert_eq!(imported.verify_work(), work);
        let next = run(compile(&host, continuation, options, &policy)).unwrap();
        let realm = Realm::new(&host, &policy);
        assert_eq!(run(realm.execute(&imported)).unwrap(), Value::Boolean(true));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(run(restored.execute(&next)).unwrap(), Value::Boolean(true));
        }
        assert_eq!(run(realm.execute(&next)).unwrap(), Value::Boolean(true));
    }
}

/// Legacy class contents and an escaped backslash remain separate atoms.
/// Invalid code points must still be rejected after all padding is scanned.
#[test]
fn only_unicode_escapes_save_scratch() {
    let padding = "0".repeat(128);
    let options = CompileOptions::default();
    let script = format!(
        r#"/[\\u{{{padding}61}}]/u.test("0") && /[\u{{{padding}61}}]/.test("6") &&
            /[\\\u{{{padding}61}}]/u.test("a") && !/[\u{{{padding}61}}]/v.test("0")"#
    );
    let invalid = format!(r"/\u{{{padding}110000}}/u");
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Services::new(false);
        let program = run(compile(&host, &script, options, &policy)).unwrap();
        assert_eq!(
            run(Realm::new(&host, &policy).execute(&program)).unwrap(),
            Value::Boolean(true)
        );
        host.patterns.limit = 64;
        assert!(matches!(
            run(compile(&host, &script, options, &policy)),
            Err(CompileError::Fault(Fault::Host(Failure::Pattern(_))))
        ));
        assert!(matches!(
            run(compile(&host, &invalid, options, &policy)),
            Err(CompileError::Syntax { offset: 0, .. })
        ));
    }
}
