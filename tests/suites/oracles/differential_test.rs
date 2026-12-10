//! Native engines have host access. All source comes from bounded templates in this test.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::pin::pin;
use std::process::Command;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileError, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault,
    Host, HostBinding, HostCall, HostResult, Limit, ObjectHandle, Policy, Realm, Resource, Runtime,
    StringId, Value, compile, export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

const ENGINES: [&str; 3] = ["NODE", "BUN", "QJS"];
const PROBE: ExtensionId = ExtensionId::new(1);

const DRIVER: &str = r#"
function value(v) {
    if (v === undefined) return 'undefined';
    if (v === null) return 'null';
    if (typeof v === 'boolean') return String(v);
    if (typeof v === 'number') {
        if (Number.isNaN(v)) return 'NaN';
        const bits = new DataView(new ArrayBuffer(8));
        bits.setFloat64(0, v);
        return 'f64:' + bits.getUint32(0).toString(16).padStart(8, '0')
                      + bits.getUint32(4).toString(16).padStart(8, '0');
    }
    if (typeof v === 'string') {
        let result = 'utf16:';
        for (let i = 0; i < v.length; ++i) {
            result += v.charCodeAt(i).toString(16).padStart(4, '0');
        }
        return result;
    }
    throw new Error('unexpected oracle value');
}

// Select the eval context independently of each CLI's own strictness.
const directive = strict ? "'use strict';" : '';
const evaluate = Function('source', 'probe', directive + 'return eval(source)');
function run(index, source) {
    let calls = 0;
    function probe(arg, fail) {
        console.log(index + ' call:' + value(arg));
        ++calls;
        if (fail === true) throw arg;
        return calls;
    }
    let result;
    try {
        result = evaluate(source, probe);
    } catch (e) {
        if (e instanceof SyntaxError) {
            // These templates have the same early errors as function bodies.
            // A runtime SyntaxError, such as invalid JSON, is a guest throw.
            try {
                Function(directive + source);
            } catch (early) {
                if (early instanceof SyntaxError) return 'error:SyntaxError';
                throw early;
            }
        }
        if (e instanceof Error) return 'throw:' + e.name;
        return 'throw:' + value(e);
    }
    return 'normal:' + value(result);
}
"#;

#[derive(Default)]
struct Recorder {
    trace: Mutex<Trace>,
}

impl Recorder {
    fn install_probe<'r>(realm: &'r Realm<'_, Self>) -> ObjectHandle<'r> {
        let binding = HostBinding::Function {
            arity: 2,
            service: PROBE,
        };
        run(realm.install(None, "probe", binding)).unwrap()
    }

    /// Each host call suspends once. All other services complete immediately.
    fn drive<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        let before = self.trace.lock().unwrap().calls;
        let mut future = pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        for pending in 0..32 {
            if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
                assert_eq!(self.trace.lock().unwrap().calls - before, pending);
                return result;
            }
        }
        panic!("exceeded the bounded host schedule")
    }

    /// Preserve the boundaries between jobs, including jobs without calls.
    fn drain(&self, realm: &Realm<'_, Self>) -> Result<Vec<u32>, String> {
        let mut calls = Vec::new();
        for _ in 0..16 {
            match self.drive(realm.run_next_job()) {
                Ok(true) => calls.push(self.trace.lock().unwrap().calls),
                Ok(false) => return Ok(calls),
                Err(error) => return Err(format!("job:{error:?}")),
            }
        }
        Err("unexpected job count".to_owned())
    }
}

impl Host for Recorder {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Recorder);

impl ExtensionHost for Recorder {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        assert_eq!(service, PROBE);
        let arg = call
            .arguments()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        let text = primitive(arg, |id| utf16(call.string(id).unwrap()));
        let count = {
            let mut trace = self.trace.lock().unwrap();
            trace.events.push(format!("call:{text}"));
            trace.calls += 1;
            trace.calls
        };
        let result = if call.arguments().get(1) == Some(&Value::Boolean(true)) {
            HostResult::Throw(arg)
        } else {
            HostResult::Return(Value::Number(f64::from(count)))
        };
        let mut ready = false;
        poll_fn(|cx| {
            if ready {
                Poll::Ready(())
            } else {
                ready = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await;
        Ok(Some(result))
    }
}

#[derive(Default)]
struct Trace {
    calls: u32,
    events: Vec<String>,
}

struct Sequence(u32);

impl Sequence {
    fn draw(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 16
    }

    fn number(&mut self) -> u32 {
        match self.draw() % 8 {
            0 => 0,
            1 => 1,
            2 => 2_147_483_648,
            3 => u32::MAX,
            _ => self.draw(),
        }
    }

    fn choose(&mut self, values: &[&'static str]) -> &'static str {
        values[usize::try_from(self.draw()).unwrap() % values.len()]
    }

    fn expression(&mut self, operators: &[&'static str]) -> String {
        let mut value = self.number().to_string();
        for _ in 0..6 {
            let rhs = self.choose(&[
                "true",
                "false",
                "null",
                "(void 0)",
                "0",
                "(-0)",
                "5e-324",
                "1.7976931348623157e308",
                "9007199254740993",
                "0.1",
                "1e309",
            ]);
            let binary = self.choose(operators);
            let unary = self.choose(&["!", "+", "-", "~", "void"]);
            value = match self.draw() % 4 {
                0 => format!("{unary} ({value})"),
                1 => format!("{rhs} {binary} ({value})"),
                2 => format!("({value}) {binary} {rhs}"),
                _ => format!("{value} {binary} {rhs}"),
            };
        }
        value
    }
}

fn programs(seed: u32) -> Vec<String> {
    let mut inputs = Vec::new();
    let mut seq = Sequence(seed);
    for _ in 0..32 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let arithmetic = seq.expression(&["+", "-", "*", "/", "%"]);
        inputs.extend([
            format!("{a} + {b} * {c};"),
            format!("{a} - {b} - {c};"),
            format!("-({a} * {b}) % {c};"),
            format!("{a} / {b} / {c};"),
            format!("{a} / ({b} - {c});"),
            format!("!+({a} % {b});"),
            format!("~(-{a} / {b});"),
            format!("void ({a} * {b});"),
            format!("-{a} ** {b};"),
            format!("{a}; {{ {arithmetic}; }} {{ ; }}"),
            format!("0x{a:x} + 0o{b:o} * 0b{c:b};"),
            format!("1_{a}.0_1e-1;"),
            format!("0{a:o};"),
        ]);
    }
    // Append domains so prior seeds and case indices remain replayable.
    for _ in 0..32 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let unit = seq.draw();
        let scalar = 0x1_0000 + ((a ^ b) & 0xf_ffff);
        let lead = 0xd800 + ((scalar - 0x1_0000) >> 10);
        let trail = 0xdc00 + (scalar & 0x3ff);
        inputs.extend([
            seq.expression(&[
                "+", "-", "*", "/", "%", "<", ">", "<=", ">=", "==", "!=", "===", "!==", "&", "|",
                "^", "<<", ">>", ">>>", "&&", "||",
            ]),
            format!("{a} / {b} >>> -{c};"),
            format!("-{a} >> {c} ^ {b} & ~{c};"),
            format!("({a} < {b} || {c} == false) && ({a} !== null);"),
            format!(r"({a} || {b}) && '\uD800\u{unit:04x}\uDC00';"),
            format!(r"'\u{{{scalar:x}}}' === '\u{lead:04x}\u{trail:04x}';"),
        ]);
    }
    for _ in 0..16 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let unit = seq.draw();
        inputs.extend([
            format!("{a} * ;"),
            format!("'use strict'; 0{a:o};"),
            format!("({a} ? null : {b}) ?? {c};"),
            format!("{a}; if ({b} < {c}) throw -{a};"),
            format!(r"throw '\uD800\u{unit:04x}';"),
            format!("try {{ throw {a}; }} catch {{ {b}; }} finally {{ {c}; }}"),
            format!("try {{ throw {a}; }} finally {{ if ({c}) throw {b}; }}"),
            format!("do {{ {a}; if ({b}) continue; {c}; }} while (false);"),
            format!("switch ({a}) {{ case {b}: {c}; break; default: {a}; case {c}: {b}; }}"),
            format!("out: {{ try {{ {a}; break out; }} finally {{ if ({c}) throw {b}; }} }}"),
        ]);
    }
    // Each decimal digit of t records one observable effect in evaluation order.
    for _ in 0..8 {
        let a = seq.number();
        let b = seq.number();
        let stop = seq.draw() % 4;
        inputs.extend([
            format!("let t=0; {a} && (t=1); {b} || (t=t*10+2); (t=t*10+3)+(t=t*10+4); t"),
            format!("let t=0; try {{ t=1; throw {b}; }} catch(e) {{ t=t*10+(e?2:3); }} finally {{ t=t*10+4; }} t"),
            format!("let t=1; for(let i=0;i<3;i++) {{ try {{ if(i=={stop}) continue; t=t*10+i; }} finally {{ t=t*10+4; }} }} t"),
            format!("let t=1; switch({stop}) {{ case (t=t*10+2,0): t=t*10+3; default: t=t*10+4; case (t=t*10+5,1): t=t*10+6; }} t"),
            format!("let x={a}; {{ let x={b}; x++; }} x"),
            format!("const x={a}; x={b};"),
            format!("let x={a}?x:{b}; x"),
            format!("let x={stop}; x += x++ + ++x; x"),
            format!("let x={stop}?null:false; let y={a}; x ??= y++; x ||= (y+=2); x &&= y; y"),
            format!("typeof missing{a}"),
        ]);
    }
    for _ in 0..4 {
        let a = seq.number();
        let b = seq.number();
        let index = seq.draw() % 4;
        let unit = seq.draw();
        inputs.extend([
            format!("let o={{x:{a}}}, p=o; p.x += {b}; o.x;"),
            format!("let o={{x:{a}}}, p={{__proto__:o}}; p.x+={b}; p.x-o.x"),
            format!("let o={{'01':{a}, 1:{b}}}; o['01']-o[1]"),
            format!("({{1_0:{a}, 0xff:{b}}})[255]"),
            format!("let t=0; let o={{[++t]:{a}+(++t),[++t]:{b}+(++t)}}; o[1]-o[3]"),
            format!("let x=[{a},,{b},]; x[{index}]"),
            format!("let x=[,{a},,]; x.length"),
            format!("let x=[{a},{b}]; x.length=1; x[1]"),
            format!("let x=[]; x[{index}]={a}; x.length"),
            format!("let x=[{a},{b}],i=0; x[i++] += i; x[0]"),
            format!("let o={{v:{a}}}; o.v += o.v = {b}; o.v"),
            format!("let o=null,t={a}; o?.[t++]; t"),
            format!("let o=null,t={a}; o?.x.y(t++); t"),
            format!("let t={a}; try {{ null[t++] = ++t; }} catch {{}} t"),
            format!("null[{index}]"),
            format!("({a})()"),
            format!("JSON.parse('[{a},{b}]')[{index}]"),
            format!("JSON.parse('[{a},]')"),
            format!(r"JSON.parse('{{\x22x\x22:{a},\x22x\x22:{b}}}').x"),
            format!(r"'\uD800\u{unit:04x}\uDC00'[{index}]"),
            format!(r"'\uD800\u{unit:04x}\uDC00'.length"),
            format!(r"('A\u030A' + {a}).normalize('NFC')"),
            format!(r"'abc'.normalize('x{a}')"),
            format!("let p=[{a}]; p.length = -1"),
        ]);
    }
    for _ in 0..4 {
        let a = seq.number();
        let b = seq.number();
        let index = seq.draw() % 3;
        inputs.extend([
            format!("function f(x) {{ return () => ++x; }} let inc=f({a}); inc()+inc()"),
            format!("function f(n) {{ return n ? n+f(n-1) : {a}; }} f({index})"),
            format!("function C(x, ...xs) {{ this.get=()=>this.x; this.x=x+xs[0]; return 7; }} new C({a},{b}).get()"),
            format!("let x={a}; function read() {{ return x; }} {{ let x={b}; read(); }}"),
            format!("let xs=[]; for(let i=0;i<3;i++) xs[i]=()=>i; xs[{index}]()"),
            format!("let t=1; function f() {{ try {{ throw {a}; }} finally {{ t=t*10+2; }} }} try {{ f(); }} catch(x) {{ t=t*10+3; }} t"),
            format!("function f() {{ try {{ return {a}; }} finally {{ if({index}) return {b}; }} }} f()"),
            format!("function f(x) {{ return this===void 0 ? x : {b}; }} f({a})"),
        ]);
    }
    inputs
}

fn host_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    for _ in 0..4 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let unit = seq.draw();
        inputs.extend([
            format!("probe({a}) + probe({b}) * probe({c})"),
            format!("{a} && probe({b}); {c} || probe(null); probe(false)"),
            format!("function f(x) {{ return () => probe(++x); }} let g=f({a}); g()+g()"),
            format!("try {{ probe({a},true); }} catch (e) {{ probe(e); }} finally {{ probe({b}); }}"),
            format!(r"probe({a}); probe('\uD800\u{unit:04x}', true)"),
            format!("const p=Promise.resolve({a}); p.then(x=>probe(x)).then(n=>probe(n)); p.then(()=>probe({b})); probe({c})"),
            format!("const p=new Promise((ok,no)=>{{probe({a}); ok({b}); no({c});}}); p.then(v=>probe(v)); probe(null)"),
            format!("Promise.reject({a}).then(null,e=>probe(e)).then(n=>probe(n)); probe({b})"),
            format!("Promise.resolve({a}).then(v=>probe(v,true)).then(null,e=>probe(e)); probe({c})"),
            format!("Promise.resolve({{then:function(ok,no){{probe({a}); no({b}); ok({c});}}}}).then(null,e=>probe(e)); probe(false)"),
            format!("Promise.resolve().then(()=>probe({b})); throw probe({a})"),
        ]);
    }
    inputs
}

/// Each prefix of the job schedule leaves a different set of parked frames.
fn generator_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    for first in ["next", "return", "throw"] {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let second = seq.choose(&["next", "return", "throw"]);
        inputs.push(format!(
            "const emit = probe; \
             function* inner(v=0) {{ \
                 try {{ return yield v; }} \
                 catch (err) {{ emit(err); return yield err+1; }} \
                 finally {{ emit(-v); yield v+1; }} \
             }} \
             function* outer(v) {{ \
                 try {{ const out = yield* inner(v); emit(out); return out; }} \
                 finally {{ emit(v*10); }} \
             }} \
             let it = outer({a}); \
             function step(key,n) {{ \
                 try {{ const r = it[key](n); emit(r.value); emit(r.done); }} \
                 catch (err) {{ emit('caught'); emit(err); }} \
             }} \
             step('next', 0); \
             Promise.resolve().then(() => step('{first}', {b})) \
                 .then(() => step('{second}', {c})).then(() => step('next', 7)); \
             emit(false)"
        ));
        inputs.push(format!(
            "let obj = {{x: {a}}}, current = obj; \
             function* g(f) {{ \
                 current.x += yield f(obj.x); \
                 {{ let x = obj.x; const read = () => ++x; \
                    const n = yield read(); return f(n+read()); }} \
             }} \
             let it = g(probe); probe(it.next().value); \
             current = null; obj.x = {c}; \
             Promise.resolve().then(() => probe(it.next({b}).value)) \
                 .then(() => {{ probe(obj.x); probe(it.next({c}).value); }}); \
             probe(-0)"
        ));
        inputs.push(format!(
            "function* g(n=1) {{ let f = () => ++n; yield f; return f(); }} \
             let it = g({a}), read = it.next().value; \
             Promise.resolve().then(() => probe(read())) \
                 .then(() => probe(it.next().value)).then(() => probe(read())); \
             probe(read())"
        ));
        inputs.push(format!(
            "let api = {{ *g(f,v) {{ yield this === api; \
             try {{ return f(yield v); }} finally {{ f(v+1); }} }} }}; \
             let x = api.g(probe,{a}), y = api.g(probe,{b}); \
             probe(x.next().value); \
             Promise.resolve().then(() => probe(y.next().value)) \
                 .then(() => probe(x.next().value)).then(() => probe(y.return({c}).value)) \
                 .then(() => probe(x.next({b}).value)); \
             probe(true)"
        ));
    }
    inputs
}

/// Queue requests while the head awaits a value, a return or a delegate.
/// Terminal reactions record both result fields or the rejection.
fn async_generator_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    let results = "function done(r){probe(r.value);probe(r.done)} \
                   function fail(e){probe('rejected');probe(e)} ";
    for op in ["next", "return", "throw"] {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        inputs.push(format!(
            "{results} async function* g(n,f) {{ \
                try {{ return f(yield n); }} \
                catch(e) {{ f(e); return -e; }} finally {{ yield n+1; }} \
             }} \
             const it=g({a},probe); \
             it.next().then(done,fail); it.{op}({b}).then(done,fail); \
             it.next({c}).then(done,fail); probe(false)"
        ));
    }
    for settle in ["resolve", "reject"] {
        let a = seq.number();
        let b = seq.number();
        inputs.push(format!(
            "{results} let finish; \
             const p=new Promise((resolve,reject)=>{{finish={settle}}}); \
             async function* g() {{ \
               try {{ yield await p; }} catch(e) {{ yield -e; }} return {b}; \
             }} \
             const it=g(); it.next().then(done,fail); it.next().then(done,fail); \
             Promise.resolve().then(()=>finish({a})); probe(true)"
        ));
        inputs.push(format!(
            "{results} async function* g() {{ probe(9); }} \
             const it=g(); \
             it.return({{then(resolve,reject){{probe(0);{settle}({a});}}}}).then(done,fail); \
             probe({b})"
        ));
    }
    let a = seq.number();
    let b = seq.number();
    inputs.push(format!(
        "{results} async function* inner(n) {{ yield n; return n+1; }} \
         async function* outer(n) {{ const v=yield* inner(n); return v+1; }} \
         const it=outer({a}); \
         it.next().then(done,fail); it.next({b}).then(done,fail); probe(-0)"
    ));
    inputs
}

fn await_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    for settle in ["resolve", "reject"] {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        inputs.push(format!(
            "let finish; \
             const p = new Promise((resolve,reject) => {{ finish={settle}; }}); \
             async function f(emit,n) {{ try {{ return emit(await p); }} \
                 catch(e) {{ return emit(e,true); }} finally {{ emit(await n); }} }} \
             f(probe,{a}).then(probe,e=>probe(-e)); \
             Promise.resolve().then(() => finish({b})); probe({c})"
        ));
        inputs.push(format!(
            "const api = {{x:{a}, async sum(n) {{ \
                 const read = () => this.x; \
                 try {{ this.x += await n; }} catch(e) {{ probe(e); }} \
                 return read(); \
             }} }}; \
             api.sum(Promise.{settle}({b})).then(n=>probe(n)); \
             api.x={c}; probe(api.x)"
        ));
        inputs.push(format!(
            "const t = {{then(resolve,reject){{probe(1);{settle}({a});resolve(99);reject(0)}}}}; \
             const f = async x => {{ probe(x); return await t; }}; \
             f({b}).then(probe,e=>probe(-e)); \
             f({c}).then(probe,e=>probe(-e)); \
             probe(2)"
        ));
        inputs.push(format!(
            "function* g(n,emit) {{ try {{ return emit(yield n); }} finally {{emit(n+1)}} }} \
             const it=g({a},probe); \
             async function next() {{ try {{ \
                 probe(it.next().value); \
                 return it.next(await Promise.{settle}({b})).value; \
             }} catch(e) {{return it.return(e).value;}} }} \
             next().then(probe); probe({c})"
        ));
    }
    inputs
}

fn observe(source: &str, strict: bool, grant_probe: bool) -> String {
    let policy = Policy::default();
    let options = CompileOptions {
        strict,
        ..CompileOptions::default()
    };
    let program = match run(compile(&Local, source, options, &policy)) {
        Ok(program) => program,
        Err(CompileError::Syntax { .. }) => return "error:SyntaxError".to_owned(),
        Err(error) => return format!("compile:{error:?}"),
    };
    if !grant_probe {
        let realm = Realm::new(&Local, &policy);
        return completion(&realm, run(realm.execute(&program)));
    }
    let host = Recorder::default();
    let realm = Realm::new(&host, &policy);
    Recorder::install_probe(&realm);
    let outcome = completion(&realm, host.drive(realm.execute(&program)));
    host.trace.lock().unwrap().events.push(outcome);
    if let Err(error) = host.drain(&realm) {
        return error;
    }
    host.trace.lock().unwrap().events.join(" ")
}

fn resume_jobs(
    host: &Recorder,
    realm: &Realm<'_, Recorder>,
    probe: ObjectHandle<'_>,
    source: &str,
) -> Vec<u32> {
    let calls = host.trace.lock().unwrap().calls;
    // Even a permissive destination must honor saved limits.
    let ceiling = Policy::permissive();
    let recorded = host.trace.lock().unwrap().events.len();
    let images = [Encoding::Fixed, Encoding::Varint].map(|format| {
        let mut output = Output::new(format);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        (checkpoint, output)
    });

    // Only the restored instance needs a fresh service grant.
    let jobs = host.drain(realm).unwrap();
    let mut expected = Output::new(Encoding::Fixed);
    let complete = realm.snapshot(&mut expected).unwrap();
    for (checkpoint, output) in images {
        let denied = Recorder::default();
        let unbound = run(Realm::restore(
            &denied,
            &ceiling,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let result = denied.drive(unbound.call(probe.id(), Value::Undefined, &[]));
        assert!(
            matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ),
            "{source} {result:?}"
        );
        assert_eq!(denied.trace.lock().unwrap().calls, 0);
        drop(unbound);

        // Service identity and response position stay with the host.
        let resumed = Recorder::default();
        resumed.trace.lock().unwrap().calls = calls;
        let restored = run(Realm::restore(
            &resumed,
            &ceiling,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let probe = restored.trusted_restored_object(probe.id()).unwrap();
        restored.bind_function(probe, Some(PROBE)).unwrap();
        assert_eq!(resumed.drain(&restored).unwrap(), jobs, "{source}");
        assert_eq!(
            resumed.trace.lock().unwrap().events.as_slice(),
            &host.trace.lock().unwrap().events[recorded..],
            "{source}"
        );
        let mut recovered = Output::new(Encoding::Fixed);
        let after = restored.snapshot(&mut recovered).unwrap();
        assert!(recovered.bytes() == expected.bytes(), "{source}");
        assert_eq!(after.budget().policy(), complete.budget().policy());
        for &resource in Resource::ALL {
            assert_eq!(
                after.budget().used(resource),
                complete.budget().used(resource),
                "{source} {resource:?}"
            );
        }
    }
    jobs
}

fn completion<H>(realm: &Realm<'_, H>, outcome: Result<Value, ExecutionError<H::Error>>) -> String
where
    H: Runtime,
{
    let (kind, value) = match outcome {
        Ok(value) => ("normal", value),
        Err(ExecutionError::Exception(value)) => {
            if let Some(kind) = realm.error_kind(value).unwrap() {
                return format!("throw:{kind}");
            }
            ("throw", value)
        }
        Err(error) => return format!("execute:{error:?}"),
    };
    let result = primitive(value, |id| realm.with_string(id, utf16).unwrap());
    format!("{kind}:{result}")
}

fn primitive(value: Value, read_string: impl FnOnce(StringId) -> String) -> String {
    match value {
        Value::Undefined => "undefined".to_owned(),
        Value::Null => "null".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::Number(value) if value.is_nan() => "NaN".to_owned(),
        Value::Number(value) => format!("f64:{:016x}", value.to_bits()),
        Value::String(id) => read_string(id),
        unexpected => format!("unexpected:{unexpected:?}"),
    }
}

fn utf16(units: &[u16]) -> String {
    let mut result = String::from("utf16:");
    for unit in units {
        write!(result, "{unit:04x}").unwrap();
    }
    result
}

fn oracle(engine: &str, sources: &[String], strict: bool) -> Vec<String> {
    let mut driver = format!("const strict = {strict};\n{DRIVER}");
    for (index, source) in sources.iter().enumerate() {
        // Printable ASCII's Rust Debug escapes for strings are also valid JavaScript.
        assert!(source.bytes().all(|b| (b' '..=b'~').contains(&b)));
        writeln!(
            driver,
            "console.log('{index} ' + run({index}, {source:?}));"
        )
        .unwrap();
    }
    let output = Command::new(env::var_os(engine).unwrap())
        .env_clear()
        .args(["-e", &driver])
        .output()
        .unwrap();
    assert!(output.status.success(), "{engine} {output:?}");
    let mut results = vec![String::new(); sources.len()];
    let mut completions = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let (index, result) = line.split_once(' ').unwrap();
        let index = index.parse::<usize>().unwrap();
        if !result.starts_with("call:") {
            assert_eq!(index, completions, "{engine}");
            completions += 1;
        }
        let trace = &mut results[index];
        if !trace.is_empty() {
            trace.push(' ');
        }
        trace.push_str(result);
    }
    assert_eq!(completions, sources.len(), "{engine}");
    results
}

fn seed() -> u32 {
    match env::var("JILLCLIMB_DIFFERENTIAL_SEED") {
        Ok(value) => value.parse().unwrap(),
        Err(env::VarError::NotPresent) => 0x57a9_0b6d,
        Err(error) => panic!("{error}"),
    }
}

/// Observations preserve signed zero, NaN, lone surrogates and abrupt completion.
#[test]
fn oracle_controls() {
    let sources = [
        "-0",
        "0/0",
        "'\\uD800'",
        "throw 0",
        "1 * ;",
        "JSON.parse('[')",
        "probe(null); throw probe(false)",
        "Promise.resolve().then(() => probe(true)).then(() => probe(false)); \
         Promise.resolve().then(() => probe(null)); probe(undefined)",
    ]
    .map(String::from);
    for engine in ENGINES {
        assert_eq!(
            oracle(engine, &sources, false),
            [
                "normal:f64:8000000000000000",
                "normal:NaN",
                "normal:utf16:d800",
                "throw:f64:0000000000000000",
                "error:SyntaxError",
                "throw:SyntaxError",
                "call:null call:false throw:f64:4000000000000000",
                "call:undefined normal:f64:3ff0000000000000 call:true call:null call:false",
            ],
            "{engine}"
        );
    }
}

/// `GetValue` saves the key on a reference for `PutValue`. On a simple write
/// `PutValue` checks the base after the RHS and before key coercion (§6.2.5).
#[test]
fn computed_reference_effects() {
    // Pinned Node converts the key a second time when writing these results.
    // A changing key then writes a different property. Check the specification.
    for strict in [false, true] {
        for write in ["o[k]++", "++o[k]", "o[k]+=1", "o[k]&&=2"] {
            let source = format!(
                "let n=0,k={{toString(){{return ++n}}}},o=[0,1];\
                 {write}; n===1 && o[1]===2 && o.length===2"
            );
            assert_eq!(observe(&source, strict, false), "normal:true", "{source}");
        }
        // Pinned Bun and QuickJS-NG coerce the key even with a null base.
        let source = "let n=0,k={toString(){n++;return 'x'}},o=null;\
                      try {o[k]=++n; false} catch(e) {e instanceof TypeError && n===1}";
        assert_eq!(observe(source, strict, false), "normal:true", "{source}");
    }
}

/// Reproducible probes expose primitive values, control flow and abrupt completions.
/// Replay a held-out run using `--test_env=JILLCLIMB_DIFFERENTIAL_SEED=<decimal u32>`.
#[test]
fn seeded_expressions() {
    let seed = seed();
    let mut sources = programs(seed);
    let first_with_probe = sources.len();
    sources.extend(host_programs(seed));
    let mut report = String::from("seed\tstrict\tindex\tsource\tJILLCLIMB\tNODE\tBUN\tQJS\n");
    let mut mismatches = 0;
    for strict in [false, true] {
        let [node, bun, qjs] = ENGINES.map(|engine| {
            let mut traces = Vec::new();
            // Each native invocation receives a single size-limited command argument.
            for batch in sources.chunks(256) {
                traces.extend(oracle(engine, batch, strict));
            }
            traces
        });
        for (index, source) in sources.iter().enumerate() {
            let (n, b, q) = (&node[index], &bun[index], &qjs[index]);
            let observed = observe(source, strict, index >= first_with_probe);
            writeln!(
                report,
                "{seed}\t{strict}\t{index}\t{source}\t{observed}\t{n}\t{b}\t{q}"
            )
            .unwrap();
            if observed != *n || n != b || n != q {
                mismatches += 1;
                eprintln!(
                    "{seed}/{index} strict={strict} {source:?}: jillclimb={observed} node={n} bun={b} qjs={q}"
                );
            }
        }
    }
    if let Some(directory) = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        fs::write(PathBuf::from(directory).join("expressions.tsv"), report).unwrap();
    }
    assert_eq!(mismatches, 0, "seed={seed}, {} modes", 2 * sources.len());
}

/// Imported programs must honor the receiving host's limits. Checkpoint them
/// between jobs and compare both restored traces with fresh compilation.
#[test]
fn seeded_restores() {
    let seed = seed();
    check_restores(seed, &host_programs(seed), 3, "restores.tsv");
}

/// Generator activations and pending completions must survive both snapshot
/// encodings. Compare continuation effects and fuel with uninterrupted jobs.
#[test]
fn seeded_generator_restores() {
    let seed = seed();
    check_restores(seed, &generator_programs(seed), 4, "parked.tsv");
}

/// A second await in finally preserves or replaces the pending return or throw.
/// Restoring between jobs retains the shared object and ignores late settlements.
#[test]
fn seeded_async_completions() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    for settle in ["resolve", "reject"] {
        for completion in ["", "return other", "throw other"] {
            let start = seq.number();
            sources.push(format!(
                "let read; const shared={{}}, other={{}}; \
                 const t={{get then(){{probe(1); return function(resolve,reject){{ \
                   probe(this===t); {settle}(shared); reject(other); resolve(other); throw other; \
                 }}}}}}; \
                 async function f(){{let n={start}; read=()=>n; \
                   try {{const x=await t; probe(x===shared); ++n; return x;}} \
                   catch(e) {{probe(e===shared); --n; throw e;}} \
                   finally {{probe(read()); await 0; n+=2; probe(read()); {completion}}} \
                 }} \
                 f().then(x=>probe(x===shared?1:x===other?2:0), \
                          e=>probe(e===shared?-1:e===other?-2:0)); \
                 Promise.resolve().then(()=>probe(false)); probe(2)"
            ));
        }
    }
    check_suspensions(seed, &sources, "async-completions.tsv");
    check_restores(seed, &sources, 6, "async-jobs.tsv");
}

/// Await handlers and generator request queues survive a cache round trip,
/// suspended host effects, and both encodings at varied idle job boundaries.
#[test]
fn seeded_async_restores() {
    let seed = seed();
    check_restores(seed, &await_programs(seed), 7, "await-jobs.tsv");
    check_restores(
        seed,
        &async_generator_programs(seed),
        8,
        "generator-jobs.tsv",
    );
}

fn check_restores(seed: u32, sources: &[String], prefix_count: u32, filename: &str) {
    let trusted = Policy::permissive();
    let mut schedule = Sequence(seed);
    let mut report = String::from("seed\tstrict\tsource\tprefix_jobs\tcalls\tjob_calls\ttrace\n");
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in sources {
            let input = source.clone();
            let compiled = run(compile(&Local, &input, options, &trusted)).unwrap();
            drop(input);
            let program = run(import_cache(
                &Local,
                source,
                options,
                &trusted,
                &mut export_cache(&compiled),
            ))
            .unwrap();
            drop(compiled);

            let mut policy = Policy::default();
            policy.set(
                Resource::VerifyWork,
                Limit::Finite(program.verify_work() - 1),
            );
            let restricted = Realm::new(&Local, &policy);
            assert!(matches!(
                run(restricted.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(
                    Resource::VerifyWork
                )))
            ));
            drop(restricted);
            policy.set(Resource::VerifyWork, Limit::Finite(program.verify_work()));
            let host = Recorder::default();
            let realm = Realm::new(&host, &policy);
            let probe = Recorder::install_probe(&realm);
            let outcome = completion(&realm, host.drive(realm.execute(&program)));
            host.trace.lock().unwrap().events.push(outcome);
            drop(program);
            let mut prefix = 0;
            for _ in 0..schedule.draw() % prefix_count {
                if !host.drive(realm.run_next_job()).unwrap() {
                    break;
                }
                prefix += 1;
            }
            let calls = host.trace.lock().unwrap().calls;
            let jobs = resume_jobs(&host, &realm, probe, source);
            let trace = host.trace.lock().unwrap().events.join(" ");
            assert_eq!(trace, observe(source, strict, true), "{source}");
            writeln!(
                report,
                "{seed}\t{strict}\t{source}\t{prefix}\t{calls}\t{jobs:?}\t{trace}"
            )
            .unwrap();
        }
    }
    if let Some(directory) = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        fs::write(PathBuf::from(directory).join(filename), report).unwrap();
    }
}

/// Promise jobs interleave generator suspensions and awaits with host effects.
/// Compare the exact effect order and completion with all three native engines.
#[test]
fn seeded_suspensions() {
    let seed = seed();
    let mut sources = generator_programs(seed);
    sources.extend(await_programs(seed));
    check_suspensions(seed, &sources, "suspensions.tsv");
}

/// Pipelined async generator requests must complete in the specified order
/// even if a delegate, finalizer or explicit return yields a pending value.
#[test]
fn seeded_async_generators() {
    let seed = seed();
    check_suspensions(
        seed,
        &async_generator_programs(seed),
        "async_generators.tsv",
    );
}

fn check_suspensions(seed: u32, sources: &[String], filename: &str) {
    let mut report = String::from("seed\tstrict\tsource\tJILLCLIMB\tNODE\tBUN\tQJS\n");
    let mut errors = 0;
    for strict in [false, true] {
        let [node, bun, qjs] = ENGINES.map(|name| oracle(name, sources, strict));
        for (i, source) in sources.iter().enumerate() {
            let (n, b, q) = (&node[i], &bun[i], &qjs[i]);
            let observed = observe(source, strict, true);
            writeln!(
                report,
                "{seed}\t{strict}\t{source}\t{observed}\t{n}\t{b}\t{q}"
            )
            .unwrap();
            assert!(n.contains(" normal:f64:") && n.matches("call:").count() > 1);
            if observed != *n || n != b || n != q {
                errors += 1;
                eprintln!(
                    "{seed}/{i} strict={strict} {source:?}: jillclimb={observed} node={n} bun={b} qjs={q}"
                );
            }
        }
    }
    if let Some(directory) = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        fs::write(PathBuf::from(directory).join(filename), report).unwrap();
    }
    assert_eq!(errors, 0, "seed={seed}");
}

/// Retained raw tokens keep their brand and spelling. Nested callbacks can
/// suspend or throw as a boxed replacer key interns an earlier numeric key.
#[test]
fn seeded_json_jobs() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    let digits = seq.number();
    let unit = seq.draw();
    for token in [
        "-0.00".to_owned(),
        format!("1.{digits}e+400"),
        format!("9{digits}0000000000000001"),
        format!(r#""\ud800\u{unit:04x}""#),
    ] {
        let index = 100_000 + seq.draw();
        for fail in [false, true] {
            let json = format!("[{token}]");
            let source = format!(
                "const box = JSON.parse({json:?}, (k,v,c) => k ? JSON.rawJSON(c.source) : v); \
                 const raw = box[0], child = Object.create(raw), holder = {{raw}}; \
                 const key = new Number({index}); \
                 key[Symbol.toPrimitive] = hint => {{ \
                     probe(hint); \
                     const name = JSON.stringify({index}, (k,v) => {{ probe(v,{fail}); return v; }}); \
                     holder[name] = box[0]; \
                     return name; \
                 }}; \
                 Promise.resolve().then(() => {{ \
                     probe(raw === box[0] && JSON.isRawJSON(raw) && !JSON.isRawJSON(child)); \
                     try {{ probe(JSON.stringify(holder, [{index}, key, 'raw'])); }} \
                     catch (e) {{ probe(e); }} \
                 }}).then(() => probe(JSON.stringify([box[0], child]))); \
                 probe(Reflect.defineProperty(raw, 'rawJSON', {{value:raw.rawJSON}}))"
            );
            let text = |s: &str| utf16(&s.encode_utf16().collect::<Vec<_>>());
            let hint = text("string");
            let value = format!("f64:{:016x}", f64::from(index).to_bits());
            let first = if fail {
                value.clone()
            } else {
                text(&format!(r#"{{"{index}":{token},"raw":{token}}}"#))
            };
            let second = text(&format!("[{token},{{}}]"));
            let expected = format!(
                "call:true normal:f64:3ff0000000000000 call:true call:{hint} call:{value} call:{first} call:{second}"
            );
            assert_eq!(observe(&source, false, true), expected, "{seed} {source}");
            sources.push(source);
        }
    }
    check_suspensions(seed, &sources, "json.tsv");
    check_restores(seed, &sources, 2, "json-jobs.tsv");
}

/// String iterator aliases must share a cursor even across a snapshot. Resuming
/// a job must not repeat receiver conversion or split a valid surrogate pair.
#[test]
fn seeded_string_iterator_restores() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    for park in 0..=5 {
        let low = 0xdc00 + seq.draw() % 1024;
        let high = 0xd800 + seq.draw() % 1024;
        let source = format!(
            "const make = String.prototype[Symbol.iterator]; \
             const receiver = {{ [Symbol.toPrimitive](hint) {{ \
               probe(hint === 'string' && this === receiver); \
               return '\\u{low:04x}\\u{high:04x}\\u{low:04x}\\u{high:04x}Z'; \
             }} }}; \
             const first = make.call(receiver), second = first; \
             function step(it) {{ const r = it.next(); probe(r.value); probe(r.done); }} \
             for (let i = 0; i < {park}; ++i) step(first); \
             Promise.resolve().then(() => {{ \
               receiver[Symbol.toPrimitive] = () => probe(7, true); \
               for (const arg of [null, undefined]) {{ \
                 try {{ make.call(arg); probe(false); }} catch (e) {{ probe(e instanceof TypeError); }} \
               }} \
               step(second); \
             }}).then(() => {{ \
               try {{ make.call(receiver); probe(false); }} catch (e) {{ probe(e === 7); }} \
               for (let i = {park} + 1; i < 6; ++i) step(first); \
               probe(first === second); \
             }}); probe('park')"
        );
        let trace = observe(&source, false, true);
        // Twelve iterator fields, two receiver conversions, two type checks,
        // the thrown value, the park point and identity after the last job.
        assert_eq!(
            trace.matches("call:").count(),
            19,
            "{seed} {source} {trace}"
        );
        assert!(trace.ends_with(" call:true"), "{seed} {source} {trace}");
        sources.push(source);
    }
    check_suspensions(seed, &sources, "string_iterators.tsv");
    check_restores(seed, &sources, 1, "string_iterator_restores.tsv");
}

/// A parked for-in must retain visited and pending keys. Resume after
/// writes through a prototype alias, including early return and throw.
#[test]
fn seeded_for_in_restores() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    for close in ["next", "return", "throw"] {
        for park in 1..=7 {
            let key = seq.choose(&["2", "01", "4294967294", "4294967295", "\\uD800"]);
            let inherit = seq.draw();
            let own = seq.draw();
            let enumerable = seq.draw().is_multiple_of(2);
            sources.push(format!(
                "const p={{3:31, '{key}':32, dup:33, z:34}}; \
                 const o={{__proto__:p, 7:71, 1:11, dup:72, a:73, b:74, [Symbol()]:75}}; \
                 Object.defineProperty(o,'{key}',{{enumerable:{enumerable}, value:76}}); \
                 function* scan() {{ \
                   try {{for(const k in o) {{probe(k); yield o[k]}}}} \
                   catch(e) {{probe('catch'); probe(e)}} finally {{probe('end')}} \
                 }} \
                 const it=scan(); \
                 for(let i=0;i<{park};i++) probe(it.next().value); \
                 Promise.resolve().then(()=>{{ \
                   p.z={inherit}; o.b={own}; \
                   const r=it.{close}(99); probe(r.done); probe(r.value); \
                   for(const v of it) probe(v); probe('done'); \
                 }}); probe('park')"
            ));
        }
    }
    check_suspensions(seed, &sources, "for_in.tsv");
    check_restores(seed, &sources, 1, "for_in_restores.tsv");
}

/// Two parked name assignments share a generator frame with two enumeration
/// cursors. Only a normal resume uses the pre-yield values for both writes.
#[test]
fn parked_assignments_in_for_in() {
    let mut sources = Vec::new();
    for resume in ["next", "return", "throw"] {
        let writes = resume == "next";
        let thrown = resume == "throw";
        sources.push(format!(
            "let x=1,y=2,read,closed=0; const o={{a:1,b:2}}; \
             function* walk() {{ \
                 outer: for(const k in o) {{ \
                     if(k==='b') return 9; \
                     for(const j in o) {{ \
                         read=()=>k+j; \
                         try {{ x += y += yield read(); }} \
                         finally {{ ++closed; probe(read()); probe(x); probe(y); }} \
                         continue outer; \
                     }} \
                 }} \
             }} \
             const it=walk(),r=it.next(),alias=read; \
             if(r.done || r.value!=='aa') throw 11; \
             Promise.resolve().then(()=>{{ \
                 x=41;y=42; let ok=false; \
                 try {{ const s=it.{resume}(4); \
                       ok=!{thrown} && s.done && s.value===({writes}?9:4); }} \
                 catch(e) {{ ok={thrown} && e===4; }} \
                 probe(ok && closed===1 && alias===read && alias()==='aa' \
                       && x===({writes}?7:41) && y===({writes}?6:42)); \
             }}); probe(r.value)"
        ));
    }
    let seed = seed();
    check_suspensions(seed, &sources, "parked-assignments.tsv");
    for strict in [false, true] {
        for source in &sources {
            assert!(
                observe(source, strict, true).ends_with(" call:true"),
                "{source}"
            );
        }
    }
    check_restores(seed, &sources, 1, "parked-assignments-restored.tsv");
}
