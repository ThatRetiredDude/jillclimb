#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    CacheReader, CompileError, CompileOptions, Goal, GrammarSyntax, LowerFrame, LowerHost, Realm,
    SyntaxCause, compile, export_cache, parse,
};
use jillclimb_bytecode::{
    CallKind, Cursor, FunctionId, ImageHost, Instruction, Register, Target, VerificationHost,
};
use jillclimb_dynamic::{
    Constructor, DynamicHost, Entry, EvalScope, FunctionSource, Rejection, Source,
};
use jillclimb_heap::{Heap, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_parser::{Node, NodeHost, ParseFrame, ParseFrameHost, PatternHost, PatternSlot};
use jillclimb_policy::{Budget, Cancellation, Capability, Fault, Limit, Policy, Resource, Stop};
use jillclimb_value::{SymbolId, Value};

#[derive(Default)]
struct Storage {
    depth: Option<usize>,
    requests: AtomicUsize,
    fail_at: usize,
    mode: Mode,
    cancelled: AtomicBool,
    denied: AtomicBool,
}

impl Storage {
    async fn slots<T>(&self, mut n: usize) -> io::Result<Vec<T>>
    where
        T: Default,
    {
        let request = self.requests.fetch_add(1, Relaxed) + 1;
        if request == self.fail_at {
            match self.mode {
                Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
                Mode::Short => n -= 1,
                Mode::Long => n += 1,
                Mode::Revoke => self.denied.store(true, Relaxed),
                Mode::Suspend => pending::<()>().await,
            }
        }
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(n).map_err(io::Error::other)?;
        buffer.resize_with(n, T::default);
        Ok(buffer)
    }
}

impl jillclimb::StringCompilationHost for Storage {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(!self.denied.load(Relaxed))
    }

    fn compilation_depth_limit(&self) -> Option<usize> {
        self.depth
    }
}

impl Cancellation for Storage {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl DynamicHost for Storage {
    type Error = io::Error;
    type SourceBuffer = Vec<u8>;
    async fn source_buffer(&self, bytes: usize) -> io::Result<Vec<u8>> {
        self.slots(bytes).await
    }
}

impl ImageHost for Storage {
    type Error = io::Error;
    type BytecodeBuffer = Vec<u8>;
    async fn bytecode_buffer(&self, bytes: usize) -> io::Result<Vec<u8>> {
        self.slots(bytes).await
    }
}

impl VerificationHost for Storage {
    type Error = io::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        self.slots(count).await
    }
}

impl PatternHost for Storage {
    type Error = io::Error;
    type PatternBuffer = Vec<PatternSlot>;
    async fn regexp_pattern(&self, slots: usize) -> io::Result<Self::PatternBuffer> {
        self.slots(slots).await
    }
}

impl NodeHost for Storage {
    type Error = io::Error;
    type ParseNodes = Vec<Node>;
    async fn parse_nodes(&self, slots: usize) -> io::Result<Self::ParseNodes> {
        self.slots(slots).await
    }
}

impl ParseFrameHost for Storage {
    type Error = io::Error;
    type ParseFrames = Vec<ParseFrame>;
    async fn parse_frames(&self, slots: usize) -> io::Result<Self::ParseFrames> {
        self.slots(slots).await
    }
}

impl LowerHost for Storage {
    type Error = io::Error;
    type LowerFrames = Vec<LowerFrame>;
    async fn lower_frames(&self, slots: usize) -> io::Result<Self::LowerFrames> {
        self.slots(slots).await
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Refuse,
    Short,
    Long,
    Revoke,
    Suspend,
}

fn script(units: &[u16]) -> Source<'_> {
    Source::Eval {
        units,
        scope: EvalScope::Global,
        strict: false,
    }
}

fn arguments(strings: &[&str]) -> (OwnedHeap<Local>, Vec<Value>) {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let mut args = Vec::new();
    for text in strings {
        ready(heap.reserve(&Local, &mut budget, 1, text.len())).unwrap();
        args.push(Value::String(
            heap.intern_str(&Local, &mut budget, text).unwrap(),
        ));
    }
    (heap, args)
}

/// Dynamic code owns the exact source and only its bytecode remains charged.
/// No constructor declaration is executed or bound to the caller's scope.
#[test]
fn canonical_function_source() {
    let (heap, args) = arguments(&[
        "x",
        "π",
        include_str!("cases/canonical_function_source.raw.js"),
    ]);
    let host = Storage::default();
    let source = FunctionSource {
        kind: Constructor::Normal,
        strings: heap.strings().unwrap(),
        args: &args,
    };
    let mut budget = Budget::new(&Policy::default());
    let result = ready(source.compile(&host, &mut budget)).unwrap().unwrap();
    let expected = "function anonymous(x,π\n) {\n'use strict';return x+π\n}";
    assert_eq!(result.image.program().source(), Some(expected));
    assert_eq!(result.entry, FunctionId(0));
    let meta = result.image.program().function(FunctionId(0)).unwrap();
    assert_eq!(meta.length, 2);
    assert!(meta.strict);
    assert!(!result.image.program().options().strict);
    assert_eq!(
        result.image.budget().used(Resource::MemoryBytes),
        result.image.program().byte_len()
    );
    drop(result);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Symbols in the parameter list or body fail before source allocation.
/// The work already spent on conversion remains charged.
#[test]
fn constructor_rejects_symbols() {
    let (heap, args) = arguments(&[
        "x",
        include_str!("cases/constructor_rejects_symbols.raw.js"),
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        for (position, cost) in [(0, 1), (1, 3)] {
            let mut values = [args[0], args[1]];
            values[position] = Value::Symbol(SymbolId::new(0));
            let source = FunctionSource {
                kind: Constructor::Normal,
                strings: heap.strings().unwrap(),
                args: &values,
            };
            let host = Storage::default();
            let mut budget = Budget::new(&policy);
            let error = ready(source.compile(&host, &mut budget))
                .unwrap()
                .err()
                .unwrap();
            assert_eq!(error, Rejection::ArgumentType);
            assert_eq!(error.to_string(), "invalid function argument");
            assert!(error.source().is_none());
            assert_eq!(host.requests.load(Relaxed), 0);
            assert_eq!(budget.used(Resource::Fuel), cost);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.used(Resource::ParseWork), 0);
        }
    }
}

/// Neither comments nor added declarations can bridge the generated
/// parameter/body delimiters. Function-wide early errors still apply.
#[test]
fn constructor_boundaries() {
    let host = Storage::default();
    for (params, body) in [
        (
            include_str!("cases/constructor_boundaries.raw.js"),
            include_str!("cases/constructor_boundaries_2.raw.js"),
        ),
        (
            include_str!("cases/constructor_boundaries_3.raw.js"),
            include_str!("cases/constructor_boundaries_4.raw.js"),
        ),
        ("a", include_str!("cases/constructor_boundaries_5.raw.js")),
        (
            include_str!("cases/constructor_boundaries_6.raw.js"),
            include_str!("cases/constructor_boundaries_7.raw.js"),
        ),
        (
            include_str!("cases/constructor_boundaries_8.raw.js"),
            include_str!("cases/constructor_boundaries_9.raw.js"),
        ),
        ("x", include_str!("cases/constructor_boundaries_10.raw.js")),
    ] {
        let (heap, args) = arguments(&[params, body]);
        let source = FunctionSource {
            kind: Constructor::Normal,
            strings: heap.strings().unwrap(),
            args: &args,
        };
        let mut budget = Budget::new(&Policy::default());
        let error = ready(source.compile(&host, &mut budget))
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(error, Rejection::Syntax(None), "{params} {body}");
        assert_eq!(error.to_string(), "invalid dynamic source");
        assert!(error.source().is_none());
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Only a derived constructor permits eval to call super. Capture the
/// constructor before argument effects and bind this on normal return.
#[test]
fn eval_super_call() {
    let host = Storage::default();
    for text in [
        include_str!("cases/eval_super_call.raw.js"),
        include_str!("cases/eval_super_call_2.raw.js"),
        include_str!("cases/eval_super_call_3.raw.js"),
    ] {
        let units: Vec<_> = text.encode_utf16().collect();
        let mut budget = Budget::new(&Policy::default());
        let source = |scope| Source::Eval {
            units: &units,
            strict: true,
            scope,
        };
        assert!(matches!(
            ready(source(EvalScope::Function).compile(&host, &mut budget)),
            Ok(Err(Rejection::Syntax(None)))
        ));
        let compiled = ready(source(EvalScope::DerivedConstructor).compile(&host, &mut budget))
            .unwrap()
            .unwrap();
        let program = compiled.image.program();
        let mut ops =
            (0..program.layout().instructions).map(|pc| program.instruction(Target(pc)).unwrap());
        let first = ops.find(|op| {
            matches!(
                op,
                Instruction::Call { .. } | Instruction::SuperConstructor { .. }
            )
        });
        let Some(Instruction::SuperConstructor { dst }) = first else {
            panic!("callee must precede argument evaluation");
        };
        let prefix = Register(dst.0 + 1);
        assert!(ops.any(|op| matches!(op, Instruction::Call { dst, .. } if dst == prefix)));
        let call = if text.contains("...") {
            let list = Cursor(0);
            assert!(ops.any(|op| op == Instruction::StartList { list }));
            assert_eq!(
                ops.next(),
                Some(Instruction::AppendList {
                    list,
                    value: prefix
                })
            );
            Instruction::CallList {
                dst,
                callee: dst,
                list,
                kind: CallKind::Super,
            }
        } else {
            Instruction::ConstructSuper {
                dst,
                callee: dst,
                count: 2,
            }
        };
        assert!(ops.any(|op| op == call));
        assert_eq!(ops.next(), Some(Instruction::BindThis { src: dst }));
    }
}

/// Dynamic compilation checks host authority even with unlimited quotas.
/// Raw source with a lone surrogate must never undergo lossy replacement.
#[test]
fn permission_and_source() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        host.denied.store(true, Relaxed);
        assert!(matches!(
            ready(script(&[]).compile(&host, &mut budget)),
            Err(Fault::MissingCapability(Capability::StringCompilation))
        ));
        assert_eq!(host.requests.load(Relaxed), 0);
        host.denied.store(false, Relaxed);
        assert!(matches!(
            ready(script(&[0xd800]).compile(&host, &mut budget)),
            Ok(Err(Rejection::Syntax(_)))
        ));
        let source = [0x27, 0xdb80, 0xdc00, 0xd800, 0x27];
        let encoded = ready(Source::Script(&source).compile(&host, &mut budget))
            .unwrap()
            .unwrap();
        assert!(encoded.image.program().source().is_none());
        assert!(encoded.image.program().source_units().unwrap().eq(source));
        // The UTF-8 cache cannot verify this image. Reject before
        // publishing even the header or exposing marker text as source.
        assert!(matches!(
            export_cache(
                &encoded
                    .image
                    .program()
                    .borrowed()
                    .unwrap()
                    .into_top_level()
                    .unwrap()
            )
            .next_record(),
            Err(Fault::Unsupported)
        ));
        drop(encoded);
        let text = include_str!("cases/permission_and_source.raw.js");
        let units: Vec<_> = text.encode_utf16().collect();
        let result = ready(script(&units).compile(&host, &mut budget))
            .unwrap()
            .unwrap();
        assert_eq!(result.entry, Entry::Eval);
        assert!(result.image.program().options().strict);
        assert_eq!(result.image.program().source(), Some(text));
    }
}

/// The internal Eval goal allows inherited new.target in a function.
/// A public parser, compiler or top-level execution cannot use this goal.
#[test]
fn eval_goal_is_internal() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let units: Vec<_> = include_str!("cases/eval_goal_is_internal.raw.js")
        .encode_utf16()
        .collect();
    assert!(matches!(
        ready(script(&units).compile(&host, &mut budget)),
        Ok(Err(Rejection::Syntax(None)))
    ));
    let source = Source::Eval {
        units: &units,
        strict: true,
        scope: EvalScope::Function,
    };
    let compiled = ready(source.compile(&host, &mut budget)).unwrap().unwrap();
    let program = compiled.image.program();
    assert_eq!(program.options().goal, jillclimb::bytecode::Goal::Eval);
    assert!(program.options().strict);
    assert!(program.borrowed().unwrap().into_top_level().is_none());
}

/// A second eval cannot reset the compilation allowance. All cumulative
/// dimensions have inclusive bounds, real zero and terminal failures.
#[test]
fn cumulative_quotas() {
    let host = Storage::default();
    let units: Vec<_> = include_str!("cases/cumulative_quotas.js")
        .encode_utf16()
        .collect();
    let source = script(&units);
    let mut original = Budget::new(&Policy::permissive());
    drop(
        ready(source.compile(&host, &mut original))
            .unwrap()
            .unwrap(),
    );
    for resource in [
        Resource::ParseWork,
        Resource::CompileWork,
        Resource::VerifyWork,
        Resource::Fuel,
    ] {
        let used = original.used(resource);
        assert!(used > 0);
        for limit in [0, used - 1, used] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            if limit == used {
                drop(ready(source.compile(&host, &mut budget)).unwrap().unwrap());
            }
            let requests = host.requests.load(Relaxed);
            assert!(
                matches!(ready(source.compile(&host,&mut budget)),Err(Fault::Exhausted(r)) if r == resource),
                "{resource:?} {limit}"
            );
            assert!(matches!(budget.poll(&host), Err(Stop::Exhausted(r)) if r == resource));
            if resource == Resource::ParseWork && limit != used - 1 {
                assert_eq!(host.requests.load(Relaxed), requests);
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Every request, including lowering after successful parsing, is fallible.
/// Cancelling or dropping a suspended compilation releases partial storage.
#[test]
fn all_storage_failures() {
    let units: Vec<_> = include_str!("cases/all_storage_failures.js")
        .encode_utf16()
        .collect();
    let source = script(&units);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        drop(ready(source.compile(&host, &mut budget)).unwrap().unwrap());
        assert!(host.requests.load(Relaxed) >= 6);
        for fail_at in 1..=host.requests.load(Relaxed) {
            for mode in [
                Mode::Refuse,
                Mode::Short,
                Mode::Long,
                Mode::Revoke,
                Mode::Suspend,
            ] {
                let host = Storage {
                    fail_at,
                    mode,
                    ..Storage::default()
                };
                let mut budget = Budget::new(&policy);
                budget.spend(&host, Resource::MemoryBytes, 41).unwrap();
                let mut cx = Context::from_waker(Waker::noop());
                {
                    let mut request = pin!(source.compile(&host, &mut budget));
                    let result = request.as_mut().poll(&mut cx);
                    match mode {
                        Mode::Refuse => assert!(
                            matches!(result,Poll::Ready(Err(Fault::Host(error))) if error.kind()==io::ErrorKind::OutOfMemory)
                        ),
                        Mode::Short | Mode::Long => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Mode::Revoke => assert!(matches!(
                            result,
                            Poll::Ready(Err(Fault::MissingCapability(
                                Capability::StringCompilation
                            )))
                        )),
                        Mode::Suspend => assert!(result.is_pending()),
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 41);
                if matches!(mode, Mode::Suspend) {
                    host.requests.store(0, Relaxed);
                    {
                        let mut request = pin!(source.compile(&host, &mut budget));
                        assert!(request.as_mut().poll(&mut cx).is_pending());
                        host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            request.as_mut().poll(&mut cx),
                            Poll::Ready(Err(Fault::Cancelled))
                        ));
                    }
                } else {
                    host.denied.store(false, Relaxed);
                    drop(ready(source.compile(&host, &mut budget)).unwrap().unwrap());
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 41);
            }
        }
    }
}

/// An explicitly requested host Script starts in global code. Its lexical
/// and var declarations remain visible to subsequent scripts in the realm.
#[test]
fn host_script_goal() {
    let host = Storage::default();
    let source = include_str!("cases/host_script_goal.js");
    let units = source.encode_utf16().collect::<Vec<_>>();
    let script = Source::Script(&units);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let compiled = ready(script.compile(&host, &mut budget)).unwrap().unwrap();
        assert_eq!(compiled.entry, Entry::Script);
        let program = compiled
            .image
            .program()
            .borrowed()
            .unwrap()
            .into_top_level()
            .unwrap();
        assert_eq!(program.options(), CompileOptions::default());
        let realm = Realm::new(&jillclimb_host::Local, &policy);
        ready(realm.execute(&program)).unwrap();
        let check = ready(jillclimb::compile(
            &jillclimb_host::Local,
            include_str!("cases/host_script_goal_2.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert_eq!(ready(realm.execute(&check)).unwrap(), Value::Boolean(true));
        drop(compiled);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let requests = host.requests.load(Relaxed);
        host.denied.store(true, Relaxed);
        assert!(matches!(
            ready(script.compile(&host, &mut budget)),
            Err(Fault::MissingCapability(Capability::StringCompilation))
        ));
        assert_eq!(host.requests.load(Relaxed), requests);
        host.denied.store(false, Relaxed);
        let invalid = include_str!("cases/eval_goal_is_internal.raw.js")
            .encode_utf16()
            .collect::<Vec<_>>();
        assert!(matches!(
            ready(Source::Script(&invalid).compile(&host, &mut budget)),
            Ok(Err(Rejection::Syntax(None)))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// A direct eval can carry a Send-only private resolver to another thread.
/// Script compilation must never inherit the resolver's private names.
#[test]
fn private_resolver_moves_exclusively() {
    let host = Storage::default();
    let units: Vec<_> = include_str!("cases/private_resolver_moves_exclusively.raw.js")
        .encode_utf16()
        .collect();
    let source = Source::Eval {
        units: &units,
        scope: EvalScope::Method,
        strict: true,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let seen = std::cell::Cell::new(false);
        let future = source.compile_in(&host, &mut budget, move |_, name| {
            assert_eq!(name, "#key");
            if seen.replace(true) {
                return Err(Fault::Host(io::ErrorKind::PermissionDenied.into()));
            }
            Ok(true)
        });
        let result =
            std::thread::scope(|threads| threads.spawn(move || ready(future)).join().unwrap());
        assert!(
            matches!(&result, Err(Fault::Host(e)) if e.kind() == io::ErrorKind::PermissionDenied)
        );
        drop(result);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        let script = Source::Script(&units).compile_in(&host, &mut budget, |_, _| {
            panic!("script cannot inherit private names")
        });
        assert!(matches!(ready(script), Ok(Err(Rejection::Syntax(None)))));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let valid = ready(source.compile_in(&host, &mut budget, |_, name| Ok(name == "#key")))
            .unwrap()
            .unwrap();
        assert_eq!(valid.entry, Entry::Eval);
        drop(valid);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// A resolver can revoke permission even when malformed input never calls it.
#[test]
fn resolver_retirement_precedes_eval_outcome() {
    struct Revoke<'a>(&'a AtomicBool);

    impl Drop for Revoke<'_> {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }

    for policy in [Policy::default(), Policy::permissive()] {
        for (text, valid) in [
            (include_str!("cases/private_resolution.raw.js"), true),
            (
                include_str!("cases/incomplete_private_resolution.raw.js"),
                false,
            ),
        ] {
            let host = Storage::default();
            let units: Vec<_> = text.encode_utf16().collect();
            let source = Source::Eval {
                units: &units,
                scope: EvalScope::Method,
                strict: true,
            };
            let mut budget = Budget::new(&policy);
            let revoke = Revoke(&host.denied);
            let result = ready(source.compile_in(&host, &mut budget, move |_, key| {
                let _held = &revoke;
                Ok(key == "#key")
            }));
            assert!(host.denied.load(Relaxed));
            assert!(matches!(
                result,
                Err(Fault::MissingCapability(Capability::StringCompilation))
            ));
            drop(result);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            host.denied.store(false, Relaxed);
            let retry =
                ready(source.compile_in(&host, &mut budget, |_, key| Ok(key == "#key"))).unwrap();
            assert_eq!(retry.is_ok(), valid);
            drop(retry);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Early errors keep their UTF-8 offsets and source-independent causes
/// in both public entry points, including inside yield operands.
#[test]
fn grammar_causes() {
    for (source, marker, cause) in [
        (
            include_str!("cases/grammar_causes.raw.js"),
            "of",
            GrammarSyntax::AsyncForOf,
        ),
        (
            include_str!("cases/grammar_causes_2.raw.js"),
            "secret",
            GrammarSyntax::InvalidForTarget,
        ),
        (
            include_str!("cases/grammar_causes_3.raw.js"),
            "secret",
            GrammarSyntax::InvalidForTarget,
        ),
        (
            include_str!("cases/grammar_causes_4.raw.js"),
            "secret",
            GrammarSyntax::ShorthandInitializer,
        ),
        (
            include_str!("cases/grammar_causes_5.raw.js"),
            "secret",
            GrammarSyntax::ShorthandInitializer,
        ),
        (
            include_str!("cases/grammar_causes_6.raw.js"),
            "secret",
            GrammarSyntax::ShorthandInitializer,
        ),
        (
            include_str!("cases/grammar_causes_7.raw.js"),
            "...",
            GrammarSyntax::ArrayRestComma,
        ),
        (
            include_str!("cases/grammar_causes_8.raw.js"),
            "secret",
            GrammarSyntax::ArrayRestInitializer,
        ),
        (
            include_str!("cases/grammar_causes_9.raw.js"),
            "secret",
            GrammarSyntax::InvalidPatternTarget,
        ),
        (
            include_str!("cases/grammar_causes_10.raw.js"),
            "eval",
            GrammarSyntax::StrictEval {
                shorthand_initializer: false,
            },
        ),
        (
            include_str!("cases/grammar_causes_11.raw.js"),
            "arguments",
            GrammarSyntax::StrictArguments {
                shorthand_initializer: false,
            },
        ),
        (
            include_str!("cases/grammar_causes_12.raw.js"),
            "eval",
            GrammarSyntax::StrictEval {
                shorthand_initializer: true,
            },
        ),
        (
            include_str!("cases/grammar_causes_13.raw.js"),
            "arguments",
            GrammarSyntax::StrictArguments {
                shorthand_initializer: true,
            },
        ),
        (
            include_str!("cases/grammar_causes_14.raw.js"),
            r"\u0069",
            GrammarSyntax::EscapedKeyword { bytes: 15 },
        ),
    ] {
        for policy in [Policy::default(), Policy::permissive()] {
            for (goal, strict) in [
                (Goal::Script, false),
                (Goal::Script, true),
                (Goal::Module, true),
            ] {
                let options = CompileOptions { goal, strict };
                let host = Storage::default();
                for error in [
                    ready(parse(&host, source, options, &policy)).err().unwrap(),
                    ready(compile(&host, source, options, &policy))
                        .err()
                        .unwrap(),
                ] {
                    let CompileError::Syntax {
                        offset,
                        cause: Some(typed),
                    } = &error
                    else {
                        panic!("{source} returned {error:?}");
                    };
                    assert_eq!(*offset, source.find(marker).unwrap());
                    assert_eq!(*typed, SyntaxCause::Grammar(cause));
                    assert_eq!(
                        error.source().unwrap().downcast_ref::<GrammarSyntax>(),
                        Some(&cause)
                    );
                    assert_eq!(typed.to_string(), cause.message());
                    assert!(!format!("{error} {error:?} {typed}").contains("secret"));
                }
            }
        }
    }
}

/// Dynamic admission uses the actual peak of the iterative parser. At
/// rejection the host retains spent work and recovers all live storage.
#[test]
fn grammar_depth() {
    let text = include_str!("cases/grammar_depth.js");
    let units: Vec<_> = text.encode_utf16().collect();
    for policy in [Policy::default(), Policy::permissive()] {
        let tree = ready(parse(
            &Storage::default(),
            text,
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let peak = tree.peak_frames();
        assert!(peak > 3);
        for depth in [Some(0), Some(peak - 1), Some(peak), Some(usize::MAX), None] {
            let host = Storage {
                depth,
                ..Storage::default()
            };
            let mut budget = Budget::new(&policy);
            let result = ready(script(&units).compile(&host, &mut budget)).unwrap();
            if depth.is_some_and(|limit| limit < peak) {
                let reason = result.as_ref().err().unwrap();
                assert_eq!(*reason, Rejection::Depth);
                assert_eq!(
                    reason.to_string(),
                    "dynamic program exceeds the host's grammar depth limit"
                );
            } else {
                assert!(result.is_ok());
            }
            drop(result);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert!(budget.used(Resource::ParseWork) >= text.len());
        }
    }
}

/// Escaped keywords name a UTF-16 span even after a lone surrogate and
/// an astral scalar. The host diagnostic must keep the source private.
#[test]
fn escaped_keyword_span() {
    let mut units = vec![0x2f, 0x2a, 0xd800, 0xdb80, 0xdc00];
    units.extend(include_str!("cases/escaped_keyword_span.raw.js").encode_utf16());
    let start = u32::try_from(units.len()).unwrap();
    units.extend(include_str!("cases/escaped_keyword_span_2.raw.js").encode_utf16());
    let mut budget = Budget::new(&Policy::default());
    let reason = ready(script(&units).compile(&Storage::default(), &mut budget))
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(reason, Rejection::EscapedKeyword { start, length: 15 });
    assert_eq!(
        reason.to_string(),
        GrammarSyntax::EscapedKeyword { bytes: 15 }.message()
    );
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Rejected guest source releases all scratch while retaining spent parse
/// work. A lower policy or a revoked grant cannot yield a catchable error.
#[test]
fn grammar_rejection() {
    let source = include_str!("cases/grammar_causes_4.raw.js");
    let units: Vec<_> = source.encode_utf16().collect();
    let code = script(&units);
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let error = ready(code.compile(&host, &mut budget))
            .unwrap()
            .err()
            .unwrap();
        let cause = GrammarSyntax::ShorthandInitializer;
        assert_eq!(error, Rejection::Syntax(Some(SyntaxCause::Grammar(cause))));
        assert_eq!(
            error.source().unwrap().downcast_ref::<GrammarSyntax>(),
            Some(&cause)
        );
        assert_eq!(
            error.to_string(),
            "shorthand defaults belong in destructuring patterns"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        assert!(budget.used(Resource::ParseWork) >= source.len());
        let cost = budget.used(Resource::ParseWork);
        for limit in [0, cost - 1, cost] {
            policy.set(Resource::ParseWork, Limit::Finite(limit));
            let mut retry = Budget::new(&policy);
            let result = ready(code.compile(&host, &mut retry));
            if limit == cost {
                assert!(matches!(result, Ok(Err(other)) if other == error));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::ParseWork))));
            }
            drop(result);
            assert_eq!(retry.used(Resource::MemoryBytes), 0);
        }
        let revoked = Storage {
            fail_at: 3,
            mode: Mode::Revoke,
            ..Storage::default()
        };
        let mut budget = Budget::new(&policy);
        assert!(matches!(
            ready(code.compile(&revoked, &mut budget)),
            Err(Fault::MissingCapability(Capability::StringCompilation))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}
