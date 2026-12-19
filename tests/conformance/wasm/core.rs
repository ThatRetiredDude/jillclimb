//! Shared runner for WebAssembly/spec test/core. WAST supplies the text
//! parser and encoder. willclimb alone decodes, validates and executes binaries.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use jillclimb_wasm_host::{Local, Reader, Stream, run, wat};
use wast::core::{
    FuncKind, Instruction, ModuleField, ModuleKind, NanPattern, V128Pattern, WastArgCore,
    WastRetCore,
};
use wast::token::{F32, F64, Id};
use wast::{QuoteWat, Wast, WastArg, WastDirective, WastExecute, WastInvoke, WastRet, parser};
use willclimb::{
    EqRef, Error, Instance, Limits, Module, ParseError, Policy, Reference, SnapshotError, Store,
    Trap, Value, export_cache, import_cache, parse,
};

// The signatures, initializers and limits are from interpreter/host/spectest.ml.
// The scripts observe the print function types, not their stdout.
const SPECTEST: &str = include_str!("core_cases/spectest.wat");

#[derive(Default, Debug)]
struct Inventory {
    directives: usize,
    assertions: usize,
    exhaustions: usize,
    malformed_text: usize,
    malformed_binary: usize,
    invalid: usize,
    failures: usize,
    cached: bool,
    imports: usize,
    snapshots: usize,
}

struct Script<'a> {
    store: Store<'a, Local>,
    modules: Vec<&'a Module<Local>>,
    definitions: BTreeMap<&'a str, &'a Module<Local>>,
    instances: BTreeMap<&'a str, Instance>,
    imports: BTreeMap<&'a str, Instance>,
}

impl<'a> Script<'a> {
    fn new(host: &'a Local, spectest: &'a Module<Local>, policy: Policy) -> Self {
        let mut store = Store::new(host, policy);
        let instance = run(store.instantiate(spectest, |_, _, _| None)).unwrap();
        Self {
            store,
            modules: vec![spectest],
            definitions: BTreeMap::new(),
            instances: BTreeMap::new(),
            imports: BTreeMap::from([("spectest", instance)]),
        }
    }

    fn instantiate(&mut self, module: &'a Module<Local>) -> Result<Instance, Error> {
        let imports = &self.imports;
        let linked = run(self.store.instantiate(module, |store, namespace, field| {
            store.grant_export(*imports.get(namespace)?, field)
        }));
        // A trapped start can leave references in an imported table.
        if linked != Err(Error::Unlinkable) {
            self.modules.push(module);
        }
        linked
    }

    fn round_trip(&mut self, host: &'a Local) -> Result<(), SnapshotError> {
        let mut stream = Stream::default();
        let checkpoint = self.store.snapshot(&mut stream)?;
        let restored = run(Store::restore(
            host,
            self.store.policy().clone(),
            &checkpoint,
            &self.modules,
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))?;
        let mut expected = Reader(&stream.0);
        if restored.snapshot(&mut expected)? != checkpoint || !expected.0.is_empty() {
            return Err(SnapshotError::Identity);
        }
        for id in self.instances.values_mut().chain(self.imports.values_mut()) {
            *id = restored.instance(id.index())?;
        }
        self.store = restored;
        Ok(())
    }

    fn publish(&mut self, id: Option<Id<'a>>, module: &'a Module<Local>) -> Result<(), String> {
        let instance = self
            .instantiate(module)
            .map_err(|e| format!("instantiate: {e:?}"))?;
        self.instances.insert("", instance);
        if let Some(id) = id {
            self.instances.insert(id.name(), instance);
        }
        Ok(())
    }

    fn global(&self, module: Option<Id<'_>>, name: &str) -> Result<Value, Error> {
        let instance = self
            .instances
            .get(module.map_or("", |id| id.name()))
            .ok_or(Error::Argument)?;
        let entry = self
            .store
            .global_entry(*instance, name)
            .ok_or(Error::Argument)?;
        self.store
            .global(entry)
            .map(|v| v.map_ref(willclimb::HostRef::raw))
    }

    fn invoke(&mut self, call: &WastInvoke<'_>) -> Result<Vec<Value>, Error> {
        let instance = self
            .instances
            .get(call.module.map_or("", |id| id.name()))
            .ok_or(Error::Argument)?;
        let export = self
            .store
            .entry(*instance, call.name)
            .ok_or(Error::Argument)?;
        let args = call.args.iter().map(argument).collect::<Vec<_>>();
        Ok(run(self.store.invoke(export, &args))?
            .raw()
            .iter()
            .collect())
    }

    fn execute(
        &mut self,
        exec: &WastExecute<'_>,
        module: Option<&'a Module<Local>>,
    ) -> Result<Vec<Value>, Error> {
        match exec {
            WastExecute::Invoke(call) => self.invoke(call),
            WastExecute::Get { module, global, .. } => Ok(vec![self.global(*module, global)?]),
            WastExecute::Wat(_) => self.instantiate(module.unwrap()).map(|_| vec![]),
        }
    }

    fn step(
        &mut self,
        directive: &WastDirective<'a>,
        module: Option<&'a Module<Local>>,
    ) -> Result<(), String> {
        match directive {
            WastDirective::Module(text) | WastDirective::ModuleDefinition(text) => {
                let module = module.unwrap();
                self.definitions.insert("", module);
                if let Some(id) = text.name() {
                    self.definitions.insert(id.name(), module);
                }
                if matches!(directive, WastDirective::Module(_)) {
                    self.publish(text.name(), module)?;
                }
            }
            WastDirective::ModuleInstance {
                instance, module, ..
            } => {
                let (id, source) = if module.is_some() {
                    (*instance, *module)
                } else {
                    (None, *instance)
                };
                let source = source.map_or("", |id| id.name());
                let module = self
                    .definitions
                    .get(source)
                    .ok_or("missing module definition")?;
                self.publish(id, module)?;
            }
            WastDirective::Register { name, module, .. } => {
                let instance = self
                    .instances
                    .get(module.map_or("", |id| id.name()))
                    .ok_or("missing instance")?;
                self.imports.insert(name, *instance);
            }
            WastDirective::Invoke(call) => {
                self.invoke(call)
                    .map_err(|e| format!("invoke {}: {e:?}", call.name))?;
            }
            WastDirective::AssertReturn { exec, results, .. } => {
                let actual = self
                    .execute(exec, module)
                    .map_err(|e| format!("expected return, got {e:?}"))?;
                if actual.len() != results.len()
                    || !actual.iter().zip(results).all(|(v, r)| {
                        let WastRet::Core(pattern) = r else {
                            panic!("unexpected result {r:?}")
                        };
                        matches_value(*v, pattern)
                    })
                {
                    return Err(format!("expected {results:?}, got {actual:?}"));
                }
            }
            WastDirective::AssertTrap { exec, message, .. } => {
                let actual = self.execute(exec, module);
                if actual != Err(Error::Trap(trap(message))) {
                    return Err(format!("expected {message}, got {actual:?}"));
                }
            }
            WastDirective::AssertExhaustion { call, .. } => {
                let actual = self.invoke(call);
                if actual != Err(Error::Exhaustion) {
                    return Err(format!("expected exhaustion, got {actual:?}"));
                }
            }
            WastDirective::AssertException { exec, .. } => {
                let actual = self.execute(exec, module);
                if !matches!(actual, Err(Error::Exception(_))) {
                    return Err(format!("expected exception, got {actual:?}"));
                }
            }
            WastDirective::AssertUnlinkable { .. } => {
                let actual = self.instantiate(module.unwrap());
                if actual != Err(Error::Unlinkable) {
                    return Err(format!("expected unlinkable, got {actual:?}"));
                }
            }
            // These phase checks must have succeeded in prepare.
            WastDirective::AssertMalformed { .. } | WastDirective::AssertInvalid { .. } => {}
            _ => panic!("unsupported directive {directive:?}"),
        }
        Ok(())
    }
}

fn prepare(
    host: &Local,
    directive: &mut WastDirective<'_>,
    counts: &mut Inventory,
) -> Result<Option<Module<Local>>, String> {
    counts.directives += 1;
    if matches!(directive, WastDirective::AssertExhaustion { .. }) {
        counts.exhaustions += 1;
    } else if !matches!(
        directive,
        WastDirective::Module(_)
            | WastDirective::ModuleDefinition(_)
            | WastDirective::ModuleInstance { .. }
            | WastDirective::Register { .. }
            | WastDirective::Invoke(_)
    ) {
        counts.assertions += 1;
    }
    let mut expected = None;
    let bytes = match directive {
        WastDirective::Module(m) | WastDirective::ModuleDefinition(m) => quote(m)?,
        WastDirective::AssertUnlinkable { module, .. }
        | WastDirective::AssertTrap {
            exec: WastExecute::Wat(module),
            ..
        }
        | WastDirective::AssertException {
            exec: WastExecute::Wat(module),
            ..
        }
        | WastDirective::AssertReturn {
            exec: WastExecute::Wat(module),
            ..
        } => encode(module)?,
        WastDirective::AssertMalformed {
            module: m @ QuoteWat::QuoteModule(..),
            ..
        } => {
            counts.malformed_text += 1;
            return if quote(m).is_err() {
                Ok(None)
            } else {
                Err("accepted malformed text".into())
            };
        }
        WastDirective::AssertMalformed { module, .. } => {
            counts.malformed_binary += 1;
            expected = Some(ParseError::Malformed);
            quote(module)?
        }
        WastDirective::AssertInvalid { module, .. } => {
            counts.invalid += 1;
            expected = Some(ParseError::Invalid);
            quote(module)?
        }
        _ => return Ok(None),
    };
    match (parse(host, &bytes, Limits::default()), expected) {
        (Ok(module), None) if counts.cached => {
            let metadata = module.metadata().ok_or("incomplete module storage")?;
            let cached = import_cache(host, &bytes, &export_cache(&metadata), Limits::default())
                .map_err(|e| format!("cache: {e:?}"))?;
            counts.imports += 1;
            Ok(Some(cached))
        }
        (Ok(module), None) => Ok(Some(module)),
        (Err(e), Some(expected)) if e == expected => Ok(None),
        (result, expected) => Err(format!(
            "expected parse error {expected:?}, got {:?}",
            result.err()
        )),
    }
}

fn trap(message: &str) -> Trap {
    match message {
        "integer divide by zero" => Trap::DivideByZero,
        "integer overflow" => Trap::IntegerOverflow,
        "invalid conversion to integer" => Trap::InvalidConversion,
        "unreachable" => Trap::Unreachable,
        "null reference"
        | "null array reference"
        | "null structure reference"
        | "null function reference"
        | "null i31 reference"
        | "uninitialized element"
        | "uninitialized element 2" => Trap::Null,
        "out of bounds memory access" => Trap::MemoryBounds,
        "out of bounds table access" | "undefined element" => Trap::TableBounds,
        "out of bounds array access" => Trap::ArrayBounds,
        "indirect call type mismatch" => Trap::TypeMismatch,
        "cast failure" => Trap::CastFailure,
        _ => panic!("unknown trap {message}"),
    }
}

fn argument(arg: &WastArg<'_>) -> willclimb::HostValue {
    let WastArg::Core(arg) = arg else {
        panic!("unexpected argument {arg:?}")
    };
    match arg {
        WastArgCore::I32(x) => Value::I32(*x),
        WastArgCore::I64(x) => Value::I64(*x),
        WastArgCore::F32(x) => Value::F32(x.bits),
        WastArgCore::F64(x) => Value::F64(x.bits),
        WastArgCore::V128(x) => Value::V128(x.to_le_bytes()),
        WastArgCore::RefHost(x) => Value::Ref(willclimb::HostRef::host(*x)),
        WastArgCore::RefExtern(x) => Value::Ref(willclimb::HostRef::external(*x)),
        WastArgCore::RefNull(_) => Value::Ref(willclimb::HostRef::NULL),
    }
}

fn matches_value(value: Value, pattern: &WastRetCore<'_>) -> bool {
    match (value, pattern) {
        (Value::I32(x), WastRetCore::I32(y)) => x == *y,
        (Value::I64(x), WastRetCore::I64(y)) => x == *y,
        (Value::F32(x), WastRetCore::F32(y)) => matches32(&x.to_le_bytes(), y),
        (Value::F64(x), WastRetCore::F64(y)) => matches64(&x.to_le_bytes(), y),
        (Value::V128(x), WastRetCore::V128(y)) => vector(x, y),
        (Value::Ref(Reference::Extern(x)), WastRetCore::RefExtern(Some(y)))
        | (Value::Ref(Reference::Host(x)), WastRetCore::RefHost(y)) => x == *y,
        (Value::Ref(Reference::Null), WastRetCore::RefNull(_))
        | (Value::Ref(Reference::Func(_)), WastRetCore::RefFunc(None))
        | (
            Value::Ref(Reference::Extern(_) | Reference::InternalExtern(_)),
            WastRetCore::RefExtern(None),
        )
        | (Value::Ref(Reference::Host(_)), WastRetCore::RefAny)
        | (
            Value::Ref(Reference::Eq(EqRef::I31(_))),
            WastRetCore::RefI31 | WastRetCore::RefAny | WastRetCore::RefEq,
        )
        | (
            Value::Ref(Reference::Eq(EqRef::Array(_))),
            WastRetCore::RefArray | WastRetCore::RefAny | WastRetCore::RefEq,
        )
        | (
            Value::Ref(Reference::Eq(EqRef::Struct(_))),
            WastRetCore::RefStruct | WastRetCore::RefAny | WastRetCore::RefEq,
        ) => true,
        (v, WastRetCore::Either(options)) => options.iter().any(|p| matches_value(v, p)),
        _ => false,
    }
}

fn vector(bytes: [u8; 16], pattern: &V128Pattern) -> bool {
    match pattern {
        V128Pattern::I8x16(p) => bytes == p.map(i8::cast_unsigned),
        V128Pattern::I16x8(p) => bytes.as_chunks::<2>().0 == p.map(i16::to_le_bytes),
        V128Pattern::I32x4(p) => bytes.as_chunks::<4>().0 == p.map(i32::to_le_bytes),
        V128Pattern::I64x2(p) => bytes.as_chunks::<8>().0 == p.map(i64::to_le_bytes),
        V128Pattern::F32x4(p) => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .zip(p)
            .all(|(x, y)| matches32(x, y)),
        V128Pattern::F64x2(p) => bytes
            .as_chunks::<8>()
            .0
            .iter()
            .zip(p)
            .all(|(x, y)| matches64(x, y)),
    }
}

fn matches32(bytes: &[u8; 4], pat: &NanPattern<F32>) -> bool {
    let bits = u32::from_le_bytes(*bytes);
    match pat {
        NanPattern::Value(y) => bits == y.bits,
        NanPattern::CanonicalNan => bits & 0x7fff_ffff == 0x7fc0_0000,
        NanPattern::ArithmeticNan => bits & 0x7fc0_0000 == 0x7fc0_0000,
    }
}

fn matches64(bytes: &[u8; 8], pat: &NanPattern<F64>) -> bool {
    let bits = u64::from_le_bytes(*bytes);
    match pat {
        NanPattern::Value(y) => bits == y.bits,
        NanPattern::CanonicalNan => bits & 0x7fff_ffff_ffff_ffff == 0x7ff8_0000_0000_0000,
        NanPattern::ArithmeticNan => bits & 0x7ff8_0000_0000_0000 == 0x7ff8_0000_0000_0000,
    }
}
fn quote(module: &mut QuoteWat<'_>) -> Result<Vec<u8>, String> {
    match module {
        QuoteWat::Wat(wat) => encode(wat),
        QuoteWat::QuoteComponent(..) => panic!("unexpected component"),
        QuoteWat::QuoteModule(_, pieces) => {
            // Quoted modules concatenate literal bytes without a separator.
            let bytes = pieces.iter().flat_map(|(_, p)| p.iter().copied()).collect();
            let source = String::from_utf8(bytes).map_err(|e| e.to_string())?;
            let mut lexer = wast::lexer::Lexer::new(&source);
            lexer.allow_confusing_unicode(true);
            let buffer = parser::ParseBuffer::new_with_lexer(lexer).map_err(|e| e.to_string())?;
            let mut wat = parser::parse::<wast::Wat<'_>>(&buffer).map_err(|e| e.to_string())?;
            encode(&mut wat)
        }
    }
}

// wast accepts extensions outside the Core 3.0 text grammar. Check syntax
// after expanding inline imports. Never type-check or rewrite a binary here.
fn encode(wat: &mut wast::Wat<'_>) -> Result<Vec<u8>, String> {
    let bytes = wat.encode().map_err(|e| e.to_string())?;
    let wast::Wat::Module(module) = wat else {
        panic!("unexpected component")
    };
    let ModuleKind::Text(fields) = &module.kind else {
        return Ok(bytes);
    };
    let mut start = false;
    let mut tag = false;
    for field in fields {
        match field {
            ModuleField::Start(_) if start => return Err("multiple starts".into()),
            ModuleField::Start(_) => start = true,
            ModuleField::Tag(_) => tag = true,
            ModuleField::Import(_) if tag => return Err("import after tag".into()),
            ModuleField::Func(f) => {
                if let FuncKind::Inline { expression, .. } = &f.kind {
                    delimiters(&expression.instrs)?;
                }
            }
            _ => {}
        }
    }
    Ok(bytes)
}

fn delimiters(instructions: &[Instruction<'_>]) -> Result<(), String> {
    let mut blocks = Vec::new();
    for instruction in instructions {
        match instruction {
            Instruction::block(_) | Instruction::loop_(_) | Instruction::try_table(_) => {
                blocks.push(false)
            }
            Instruction::if_(_) => blocks.push(true),
            Instruction::else_(_) => {
                if blocks.pop() != Some(true) {
                    return Err("unexpected else".into());
                }
                blocks.push(false);
            }
            Instruction::end(_) => {
                blocks.pop().ok_or("unexpected end")?;
            }
            Instruction::try_(_)
            | Instruction::catch(_)
            | Instruction::catch_all
            | Instruction::delegate(_)
            | Instruction::rethrow(_) => return Err("legacy exception syntax".into()),
            _ => {}
        }
    }
    if blocks.is_empty() {
        Ok(())
    } else {
        Err("missing end".into())
    }
}

fn discover(dir: &Path, files: &mut BTreeSet<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            discover(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "wast") {
            assert!(files.insert(path));
        }
    }
}

fn script(
    host: &Local,
    spectest: &Module<Local>,
    path: &Path,
    text: &str,
    counts: &mut Inventory,
    exhaustion: Option<&Policy>,
) {
    let mut lexer = wast::lexer::Lexer::new(text);
    lexer.allow_confusing_unicode(true);
    let buffer = parser::ParseBuffer::new_with_lexer(lexer).unwrap();
    let mut commands = parser::parse::<Wast>(&buffer).unwrap();

    // Own the immutable modules for the lifetime of the store. Validation
    // has no effects. All linking, instantiation and calls run in script order.
    let modules = commands
        .directives
        .iter_mut()
        .map(|d| prepare(host, d, counts))
        .collect::<Vec<_>>();
    let mut script = Script::new(
        host,
        spectest,
        exhaustion.cloned().unwrap_or_else(Policy::permissive),
    );
    let before = counts.failures;
    let mid = modules.len() / 2;
    for range in [0..mid, mid..modules.len()] {
        let steps = commands.directives[range.clone()]
            .iter()
            .zip(&modules[range]);
        for (directive, module) in steps {
            // Only the integration test supplies a finite stack. Preserve
            // directive positions so cached runs restore at the same point.
            if exhaustion.is_none() && matches!(directive, WastDirective::AssertExhaustion { .. }) {
                continue;
            }
            let outcome = match module {
                Ok(m) => script.step(directive, m.as_ref()),
                Err(e) => Err(e.clone()),
            };
            if let Err(e) = outcome {
                counts.failures += 1;
                if counts.failures - before <= 10 {
                    let line = directive.span().linecol_in(text).0 + 1;
                    eprintln!("{}:{line}: {e}", path.display());
                }
            }
        }
        if counts.cached {
            counts.snapshots += 1;
            if let Err(e) = script.round_trip(host) {
                counts.failures += 1;
                eprintln!("{}: snapshot failed: {e:?}", path.display());
            }
        }
    }
    if counts.failures - before > 10 {
        eprintln!(
            "{}: {} failed commands",
            path.display(),
            counts.failures - before
        );
    }
}

/// Run every Core script and publish only the assertions checked here.
///
/// # Panics
/// Panics if an assertion, checkpoint, inventory or output check fails.
pub fn suite(cached: bool) {
    let mut paths = BTreeSet::new();
    let root = PathBuf::from(env::var("SPEC_LICENSE").unwrap()).with_file_name("core");
    discover(&root, &mut paths);
    assert_eq!(paths.len(), 260);
    let mut counts = Inventory {
        cached,
        ..Inventory::default()
    };
    let host = Local {
        capacity_bytes: usize::MAX,
        ..Local::default()
    };
    let spectest = parse(&host, &wat(SPECTEST), Limits::default()).unwrap();
    for path in paths {
        let text = fs::read_to_string(&path).unwrap();
        script(
            &host,
            &spectest,
            path.strip_prefix(&root).unwrap(),
            &text,
            &mut counts,
            None,
        );
    }
    println!("260 core scripts: {counts:?}");
    assert_eq!(counts.directives, 65_535);
    assert_eq!(counts.assertions, 62_789);
    assert_eq!(counts.exhaustions, 15);
    assert_eq!(counts.malformed_text, 1284);
    assert_eq!(counts.malformed_binary, 712);
    assert_eq!(counts.invalid, 2765);
    assert_eq!(counts.failures, 0);
    assert_eq!(counts.snapshots, if cached { 520 } else { 0 });
    assert_eq!(counts.imports, if cached { 2547 } else { 0 });
    let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR").unwrap();
    let name = if cached {
        "cached-assertions"
    } else {
        "assertions"
    };
    fs::write(Path::new(&dir).join(name), counts.assertions.to_string()).unwrap();
}

/// Replay a complete script under the integration test's frame policy.
/// Return the number of checked `assert_exhaustion` directives.
///
/// # Panics
/// Panics if the script, a checkpoint or any assertion fails.
pub fn check_exhaustion(name: &str, policy: &Policy, cached: bool) -> usize {
    let path = PathBuf::from(env::var("SPEC_LICENSE").unwrap())
        .with_file_name("core")
        .join(name);
    let text = fs::read_to_string(&path).unwrap();
    let host = Local::default();
    let spectest = parse(&host, &wat(SPECTEST), Limits::default()).unwrap();
    let mut counts = Inventory {
        cached,
        ..Inventory::default()
    };
    script(&host, &spectest, &path, &text, &mut counts, Some(policy));
    assert_eq!(counts.failures, 0, "{name}");
    counts.exhaustions
}
