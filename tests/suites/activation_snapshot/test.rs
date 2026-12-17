//! Resume suspended functions and generators through both public snapshot encodings.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::convert::Infallible;

use jillclimb::{
    Atom, CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Realm, Resource,
    SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Clone, Default)]
struct Stream {
    atoms: Vec<Atom>,
    cursor: usize,
}

impl Stream {
    fn unique(&self, pattern: &[Atom]) -> usize {
        let mut matches = self
            .atoms
            .windows(pattern.len())
            .enumerate()
            .filter_map(|(at, window)| (window == pattern).then_some(at));
        let start = matches
            .next()
            .unwrap_or_else(|| panic!("missing {pattern:?}"));
        assert!(matches.next().is_none(), "ambiguous {pattern:?}");
        start
    }

    fn reject(
        &self,
        policy: &Policy,
        checkpoint: &jillclimb::Checkpoint,
        edits: &[(usize, Atom)],
        expected: &SnapshotError<TryReserveError, Infallible>,
    ) {
        let mut bad = self.clone();
        for &(at, atom) in edits {
            bad.atoms[at] = atom;
        }
        let error = run(Realm::restore(&Local, policy, checkpoint, &mut bad)).err();
        assert_eq!(error.as_ref(), Some(expected), "{edits:?}");
    }

    fn frame(&self, value: Value) -> usize {
        let Value::Object(owner) = value else {
            panic!("expected a generator")
        };
        self.atoms.windows(4).rposition(|window| {
            matches!(window, [Atom::U32(id),Atom::U64(_),Atom::U64(_),Atom::U8(0)] if *id==owner.index())
        }).unwrap()
    }
    fn frames(&self, kind: u8) -> Vec<usize> {
        self.atoms
            .windows(10)
            .enumerate()
            .filter_map(|(i, window)| {
                let [
                    Atom::U32(_),
                    Atom::U64(_),
                    Atom::U64(_),
                    Atom::U8(tag),
                    fields @ ..,
                ] = window
                else {
                    return None;
                };
                (*tag == kind && fields.iter().all(|a| matches!(a, Atom::U32(_)))).then_some(i)
            })
            .collect()
    }

    fn slots(&self, at: usize) -> Vec<usize> {
        let (Atom::U64(args), Atom::U64(regs)) = (self.atoms[at + 1], self.atoms[at + 2]) else {
            panic!("expected a parked window")
        };
        let mut slots = Vec::new();
        let mut next = at + 10;
        for _ in 0..args + regs {
            slots.push(next);
            let Atom::U8(tag) = self.atoms[next] else {
                panic!("expected a value tag")
            };
            next += if tag < 4 { 1 } else { 2 };
        }
        slots
    }
}

impl SnapshotWriter for Stream {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.atoms.push(atom);
        Ok(())
    }
}

impl SnapshotReader for Stream {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        let value = self.atoms.get(self.cursor).copied();
        self.cursor += 1;
        Ok(value)
    }
}

#[derive(Clone, Copy)]
enum Check<'a> {
    Script(&'a str),
    Jobs,
}

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("compile {source} failed with {error}"));
    run(realm.execute(&program))
        .unwrap_or_else(|error| panic!("execute {source} failed with {error}"))
}

fn replay(init: &str, checks: &[&str]) {
    let steps: Vec<_> = checks.iter().map(|s| Check::Script(s)).collect();
    replay_steps(init, &steps);
}

/// Two pending evaluations of one module retain separate catch bindings
/// and settle their own promises even across repeated idle restores.
#[test]
fn module_handlers_keep_result_identity() {
    use std::pin::pin;

    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let source = "const id = started++;
        try {
            try { throw tokens[id]; }
            catch (reason) { reads[id] = () => reason; await 0; throw reason; }
            finally { order += id; await 0; }
        } catch (reason) {
            order += id;
            if (reason !== tokens[id]) throw 0;
            if (id) throw reason;
            reason = tokens[1];
            reads[2] = () => reason;
        }";
    let module = run(pin!(compile(&Local, source, options, &Policy::default()))).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for codecs in [
            [Encoding::Fixed, Encoding::Varint],
            [Encoding::Varint, Encoding::Fixed],
        ] {
            let live = Realm::new(&Local, &policy);
            let setup =
                "const tokens = [{}, {}], reads = []; let order = '', started = 0; tokens[1]";
            let reason = execute(&live, setup);
            assert!(matches!(reason, Value::Object(_)));
            let start = || run(pin!(live.execute(&module))).unwrap();
            let (Value::Object(a), Value::Object(b)) = (start(), start()) else {
                panic!("missing evaluation promises");
            };
            assert_ne!(a, b);
            assert_eq!(live.promise_result(a).unwrap(), None);
            assert_eq!(live.promise_result(b).unwrap(), None);
            let mut stream = Output::new(codecs[0]);
            let mut saved = live.snapshot(&mut stream).unwrap();
            // Keep the restore and two job futures out of the frame that owns
            // the codecs and checkpoints. Local completes each on the first poll.
            let restore = |saved: &jillclimb::Checkpoint, stream: &Output| {
                let mut reader = stream.input();
                run(pin!(Realm::restore(&Local, &policy, saved, &mut reader))).unwrap()
            };
            let next = |realm: &Realm<'_, Local>| run(pin!(realm.run_next_job())).unwrap();
            let mut jobs = 0;
            loop {
                let copy = restore(&saved, &stream);
                let ready = next(&live);
                assert_eq!(next(&copy), ready);
                if !ready {
                    for realm in [&live, &copy] {
                        assert_eq!(realm.promise_result(a).unwrap(), Some(Value::Undefined));
                        assert!(matches!(realm.promise_result(b),
                            Err(ExecutionError::Exception(value)) if value == reason));
                        let result =
                            "started === 2 && order === '0101' && tokens[0] !== tokens[1] &&
                            reads[0]() === tokens[0] && reads[1]() === tokens[1] &&
                            reads[1] !== reads[2] && reads[2]() === tokens[1]";
                        assert_eq!(execute(realm, result), Value::Boolean(true));
                    }
                    break;
                }
                jobs += 1;
                assert!(jobs <= 12);
                let codec = codecs[jobs % 2];
                let mut reference = Output::new(codec);
                let expected = live.snapshot(&mut reference).unwrap();
                stream = Output::new(codec);
                saved = copy.snapshot(&mut stream).unwrap();
                assert_eq!(stream.bytes(), reference.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(
                        saved.budget().used(resource),
                        expected.budget().used(resource)
                    );
                }
            }
        }
    }
}

/// Identical pending module bodies still have distinct scopes and result
/// capabilities. Neither their owners nor their windows are interchangeable.
#[test]
fn reject_crossed_module_frames() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let options = CompileOptions {
            goal: Goal::Module,
            strict: false,
        };
        let code = run(compile(
            &Local,
            "{let x = await 42; throw x;}",
            options,
            &policy,
        ))
        .unwrap();
        let a = run(realm.execute(&code)).unwrap();
        let b = run(realm.execute(&code)).unwrap();
        let (Value::Object(a), Value::Object(b)) = (a, b) else {
            panic!("missing evaluation promises");
        };
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let frames: Vec<_> = stream
            .atoms
            .windows(8)
            .enumerate()
            .filter_map(|(i, fields)| {
                matches!(
                    fields,
                    [
                        Atom::U32(_),
                        Atom::U64(0),
                        Atom::U64(_),
                        Atom::U8(6),
                        Atom::U32(_),
                        Atom::U32(_),
                        Atom::U32(_),
                        Atom::U32(_)
                    ]
                )
                .then_some(i)
            })
            .collect();
        let [left, right] = frames[..] else {
            panic!("missing parked frames")
        };
        let Atom::U64(regs) = stream.atoms[left + 2] else {
            panic!("missing registers")
        };
        for (offset, replacement) in [
            (0, stream.atoms[right]),
            (2, Atom::U64(regs - 1)),
            (3, Atom::U8(2)),
            (4, Atom::U32(0)),
            (5, Atom::U32(0)),
            (6, stream.atoms[right + 6]),
            (7, Atom::U32(0)),
        ] {
            let mut bad = stream.clone();
            bad.atoms[left + offset] = replacement;
            assert!(
                matches!(
                    run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                    Err(SnapshotError::Invalid)
                ),
                "offset {offset}"
            );
        }
        let mut bad = stream.clone();
        for offset in [5, 6] {
            bad.atoms.swap(left + offset, right + offset);
        }
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
        let copy = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        for instance in [&realm, &copy] {
            for _ in 0..4 {
                assert!(run(instance.run_next_job()).unwrap());
            }
            assert!(!run(instance.run_next_job()).unwrap());
            for id in [a, b] {
                assert!(matches!(
                    instance.promise_result(id),
                    Err(ExecutionError::Exception(Value::Number(42.0)))
                ));
            }
        }
    }
}

fn replay_steps(init: &str, checks: &[Check<'_>]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(execute(&live, init), Value::Boolean(true));
            for &check in checks {
                let mut count = 0;
                loop {
                    let mut out = Output::new(encoding);
                    let checkpoint = live.snapshot(&mut out).unwrap();
                    let restored = run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut out.input(),
                    ))
                    .unwrap();
                    let mut copy = Output::new(encoding);
                    let again = restored.snapshot(&mut copy).unwrap();
                    assert_eq!(out.bytes(), copy.bytes());
                    for &resource in Resource::ALL {
                        assert_eq!(
                            checkpoint.budget().used(resource),
                            again.budget().used(resource)
                        );
                    }
                    let more = match check {
                        Check::Script(source) => {
                            for realm in [&live, &restored] {
                                assert_eq!(
                                    execute(realm, source),
                                    Value::Boolean(true),
                                    "{source}"
                                );
                            }
                            false
                        }
                        Check::Jobs => {
                            let ready = run(live.run_next_job()).unwrap();
                            assert_eq!(run(restored.run_next_job()).unwrap(), ready);
                            ready
                        }
                    };
                    let mut original = Output::new(encoding);
                    let mut actual = Output::new(encoding);
                    let first = live.snapshot(&mut original).unwrap();
                    let second = restored.snapshot(&mut actual).unwrap();
                    assert_eq!(original.bytes(), actual.bytes());
                    for &resource in Resource::ALL {
                        assert_eq!(
                            first.budget().used(resource),
                            second.budget().used(resource)
                        );
                    }
                    if !more {
                        break;
                    }
                    count += 1;
                    assert!(count < 64, "unexpected job loop");
                }
            }
        }
    }
}

/// A yielded closure and all aliases share the same body bindings. Injected
/// throws and returns find their original handlers, including a parked finally.
#[test]
fn start_yield_and_completion() {
    replay(
        "
        let log='';
        function* g(n=2) {
            try { n += yield () => n; return n; }
            catch(e) { log+=e; }
            finally { yield n; log+='f'; }
        }
        let a=g(), b=g(7), alias=b, c=g();
        let read=b.next().value;
        c.return(0).done && read()===7",
        &[
            "a.next().value()===2 && b===alias && alias.next(5).value===12 && read()===12",
            "b.next().value===12 && b.next().done && c.next().done && log==='f'",
            "a.throw('t').value===2 && log==='ft'",
            "a.next().done && log==='ftf'",
            "a.return(3).value===3 && read()===12",
        ],
    );
}

/// An injected throw crosses a suspended finally between two catches.
/// A queued write to the outer catch must leave the inner closure alone.
#[test]
fn nested_catch_bindings_survive_rethrow() {
    replay_steps(
        "
        const first = {}, second = {};
        function* nested() {
            try {
                try { yield first; }
                catch (reason) {
                    yield () => reason;
                    throw reason;
                } finally { yield 'cleanup'; }
            } catch (reason) {
                yield next => { const old = reason; reason = next; return old; };
                return reason;
            }
        }
        const g = nested();
        const start = g.next();
        !start.done && start.value === first",
        &[
            Check::Script(
                "const inner = g.throw(first);
                 const read = inner.value;
                 !inner.done && read() === first",
            ),
            Check::Script("const pending = g.next(); !pending.done && pending.value === 'cleanup'"),
            Check::Script(
                "const outer = g.next();
                 const write = outer.value;
                 let previous;
                 Promise.resolve(second).then(v => { previous = write(v); });
                 !outer.done && previous === undefined && read() === first",
            ),
            Check::Jobs,
            Check::Script(
                "const result = g.next();
                 result.done && result.value === second && previous === first &&
                 read() === first && first !== second",
            ),
        ],
    );
}

/// Delegation and a spread list keep their private continuations while an
/// enclosing enumeration holds an independent cursor across a yield.
#[test]
fn delegation_and_private_cursors() {
    replay(
        "
        function* g(obj) {
            for(let p in obj) {
                let n=Math.max(...[3,5], yield p);
                yield* [n, 42n];
            }
        }
        let source={a:1,b:2}, a=g(source);
        a.next().value==='a'",
        &[
            "a.next(9).value===9",
            "a.next().value===42n",
            "a.next().value==='b'",
            "a.return(2).value===2 && a.next().done",
        ],
    );
}

/// A suspended constructor and its enclosing method keep distinct argument
/// lists. Capture both callees early and read the constructor prototype late.
#[test]
fn nested_spread_across_construction() {
    replay(
        "
        let trace = '';
        const a = {}, b = {}, outer = [a], inner = [b];
        const receiver = {
            get method() {
                trace += 'G';
                return function(x, y, z) {
                    trace += 'M';
                    return [this, x, y, z];
                };
            }
        };
        function Original(x, y) {
            trace += 'C';
            this.args = [new.target, x, y];
        }
        let obj = receiver, C = Original;
        function* invoke() {
            try {
                return obj.method(...outer, new C(...inner, yield 1), yield 2);
            } finally { trace += 'F' }
        }
        const keep = invoke(), stop = invoke();
        keep.next().value === 1 && stop.next().value === 1 && trace === 'GG'",
        &[
            "obj = C = null;
             outer[0] = b;
             inner[0] = a;
             const proto = {};
             Original.prototype = proto;
             const end = stop.return(9);
             end.done && end.value === 9 && trace === 'GGF'",
            "const pause = keep.next(3);
             !pause.done && pause.value === 2 && trace === 'GGFC'",
            "Original.prototype = null;
             const done = keep.next(4), record = done.value;
             done.done && trace === 'GGFCMF' &&
             record[0] === receiver && record[1] === a && record[3] === 4 &&
             Object.getPrototypeOf(record[2]) === proto &&
             record[2].args[0] === Original &&
             record[2].args[1] === b && record[2].args[2] === 3",
        ],
    );
}

/// Object initializers resume with the supplied prototype. Old iterables
/// retain their intrinsic key and arrows retain the original caller's bindings.
#[test]
fn parked_prototype_and_lexical_bindings() {
    replay(
        "const receiver = {}, proto = { marker: 7 };
         function Maker() {
             const current = () => this, target = () => new.target;
             return (function* () {
                 const values = {
                     *[Symbol.iterator]() { yield current(); yield target(); }
                 };
                 return { __proto__: yield current(), pair: [...values] };
             })();
         }
         const plain = Maker.call(receiver), child = new Maker(), other = new Maker();
         const p = plain.next(), c = child.next(), o = other.next();
         const old = Maker.prototype;
         Maker.prototype = {};
         globalThis.Symbol = undefined;
         !p.done && p.value === receiver && !c.done && !o.done &&
         c.value !== o.value && Object.getPrototypeOf(c.value) === old",
        &[
            "const first = child.next(proto);
             first.done && first.value.marker === 7 &&
             Object.getPrototypeOf(first.value) === proto &&
             first.value.pair[0] === c.value && first.value.pair[1] === Maker",
            "const second = plain.next(null);
             second.done && Object.getPrototypeOf(second.value) === null &&
             second.value.pair[0] === receiver && second.value.pair[1] === undefined",
            "const last = other.next(8);
             last.done && Object.getPrototypeOf(last.value) === Object.prototype &&
             !Object.hasOwn(last.value, '__proto__') &&
             last.value.pair[0] === o.value && last.value.pair[1] === Maker",
        ],
    );
}

/// A parked delegation and the guest share collection cursors. Captured
/// next, late return and edits after a clear survive both snapshot codecs.
#[test]
fn delegated_collection_cursors() {
    replay(
        "
        let key={}, sym=Symbol(), log='';
        let m=new Map(), s=new Set([key, sym]), cursor=m.entries(), tail=s.values();
        function* walk() {
            try { yield* cursor; yield* tail; }
            finally { log+='f'; }
        }
        let it=walk(), links=new WeakMap([[it,cursor]]);
        m.set(key,it); m.set(1,null);
        let first=it.next().value;
        first[0]===key && first[1]===it && log===''",
        &[
            "cursor.next=()=>{ throw 'lost next'; };
             m.clear(); m.set(sym,it); let second=it.next().value;
             links.get(it)===cursor && second[0]===sym && second[1]===it",
            "it.next().value===key && first[1]===second[1]",
            "s.clear(); s.add(m); it.next().value===m && log===''",
            "tail.return=function(v){ log+='r'; return {done:true,value:v}; };
             let last=it.return(42);
             last.done && last.value===42 && log==='rf' && it.next().done",
        ],
    );
}

/// The source property key is fixed before the default yields. The target
/// retains its original base and key object, converting the key at the write.
#[test]
fn destructuring_keys_across_yield() {
    replay(
        "
        let first=Symbol('key'), second=Symbol('key'), name=first, log='';
        let key={ [Symbol.toPrimitive](hint){ log+=hint; return name; } };
        let src={ get [first](){ log+='v'; }, [second]:2 };
        let dest={}, old=dest, rest;
        function* write(){ ({[key]:dest[key]=yield 5, ...rest}=src); }
        let g=write();
        g.next().value===5 && log==='stringv'",
        &[
            "name=second; dest={}; key=null; src[second]=42; true",
            "g.next(9).done && old[second]===9 && !(first in old) &&
             !(second in dest) && rest[second]===42 && !(first in rest) &&
             log==='stringvstring'",
        ],
    );
}

/// A null destination still allows the iterator and default to run. The
/// failed write skips key conversion and its `TypeError` survives a failed close.
#[test]
fn null_destructuring_destination() {
    replay(
        "
        let log='', dest=null, key={toString(){log+='k'; return 'x'}};
        let it={
            [Symbol.iterator](){return this},
            next(){log+='n'; return {}},
            get return(){log+='r'; throw 'close'}
        };
        function* write(){[dest[key]=yield 1]=it}
        let g=write();
        g.next().value===1 && log==='n'",
        &["dest={};
           let failed=false;
           try { g.next(2); } catch(e) { failed=e instanceof TypeError; }
           failed && log==='nr' && !('x' in dest) && g.next().done"],
    );
}

/// Nested patterns may share an iterator but save separate next methods and
/// done flags. Each close looks up return again and preserves a pending throw.
#[test]
fn nested_destructuring_of_one_iterator() {
    let init = "
        let log='', count=0, fail=false, dest={}, caught;
        let it={
            [Symbol.iterator](){return this},
            get next(){
                let id=++count;
                log+=id;
                return function(){
                    if(id===1) return {value:this};
                    log+='n';
                    return {get value(){ if(fail) throw 'read'; return 7 }};
                };
            }
        };
        function* assign(){ [[dest[yield 2]]]=it }
        let g=assign();
        g.next().value===2 && log==='12'";
    let replace = "
        Object.defineProperty(it,'next',{get(){throw 'stale'}});
        it.return=function(){
            log+='r';
            this.return=()=>{log+='R'; throw 'outer'};
            throw 'first';
        };
        true";
    for (resume, thrown, trace, wrote) in [
        ("g.next('x')", "first", "12nrR", true),
        ("fail=true; g.next('x')", "read", "12nr", false),
        ("g.throw('original')", "original", "12rR", false),
        ("g.return(9)", "first", "12rR", false),
    ] {
        let check = format!(
            "try {{ {resume}; }} catch(e) {{ caught=e; }}
             caught==='{thrown}' && log==='{trace}' && g.next().done &&
             ({wrote} ? dest.x===7 : !('x' in dest))"
        );
        replay(init, &[replace, &check]);
    }
}

/// An imported suspended frame retains its live charge and original fuel.
#[test]
fn stricter_limits() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, "function* g(){yield 42} let a=g(), b=g(); b.next()");
        let mut out = Output::new(Encoding::Fixed);
        let checkpoint = realm.snapshot(&mut out).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Frames), 2);
        for limit in 0..=2 {
            let mut ceiling = policy.clone();
            ceiling.set(Resource::Frames, Limit::Finite(limit));
            let result = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut out.input(),
            ));
            if limit < 2 {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            } else {
                let restored = result.unwrap();
                let program = run(compile(
                    &Local,
                    "try {a.next()} catch(e) {}",
                    CompileOptions::default(),
                    &policy,
                ))
                .unwrap();
                assert!(matches!(
                    run(restored.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        }
        let mut ceiling = policy.clone();
        ceiling.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restored = run(Realm::restore(
            &Local,
            &ceiling,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        let program = run(compile(
            &Local,
            "b.next()",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert!(jillclimb_host::poll(restored.execute(&program)).is_pending());
    }
}

/// A callable, site, window, depth and owner form one activation. A valid
/// individual index cannot substitute for the missing cross-store relation.
#[test]
fn malformed_frames() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let av = execute(
            &realm,
            "function* g(x){ { let y=x; yield y } } let a=g(1n), b=g(7n); a.next(); a",
        );
        let bv = execute(&realm, "b");
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let a = stream.frame(av);
        let b = stream.frame(bv);
        let brand = stream
            .atoms
            .windows(2)
            .rposition(|w| w == [Atom::U8(40), Atom::U8(1)])
            .unwrap();
        for (at, value) in [
            (brand + 1, Atom::U8(2)),
            (brand + 1, Atom::U8(3)),
            (a, stream.atoms[b]),
            (a, Atom::U32(u32::MAX)),
            (a + 2, Atom::U64(u64::MAX)),
            (a + 3, Atom::U8(255)),
            (a + 4, stream.atoms[b + 4]),
            (a + 4, Atom::U32(u32::MAX)),
            (a + 5, stream.atoms[b]),
            (a + 6, Atom::U32(0)),
            (a + 7, stream.atoms[b + 7]),
            (a + 8, stream.atoms[b + 8]),
            (a + 9, Atom::U32(u32::MAX)),
            (a + 11, Atom::U32(u32::MAX)),
        ] {
            let mut bad = stream.clone();
            bad.atoms[at] = value;
            assert!(
                matches!(
                    run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                    Err(SnapshotError::Invalid)
                ),
                "index {at}"
            );
        }
        // Both changes pass a length-only parent-chain check. The verified
        // instruction must independently require the saved lexical depth.
        assert_ne!(stream.atoms[a + 9], Atom::U32(0));
        let mut bad = stream.clone();
        bad.atoms[a + 7] = bad.atoms[a + 6];
        bad.atoms[a + 9] = Atom::U32(0);
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(&restored, "a.next().done && b.next().value===7n"),
            Value::Boolean(true)
        );
    }
}

/// Private enumeration tokens cannot appear as arguments or public
/// registers, be replaced by ordinary objects, or be shared by frames.
#[test]
fn private_owner_and_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let av = execute(
            &realm,
            "
            let obj={x:1,y:2};
            function* g(v) { for(let k in v) yield v; }
            let a=g(obj), b=g(obj); a.next(); b.next(); a
        ",
        );
        let bv = execute(&realm, "b");
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let a = stream.frame(av);
        let b = stream.frame(bv);
        let objects = |at| {
            stream
                .slots(at)
                .into_iter()
                .filter(|&i| stream.atoms[i] == Atom::U8(6))
                .map(|i| i + 1)
                .collect::<Vec<_>>()
        };
        let left = objects(a);
        let right = objects(b);
        let token = *left.last().unwrap();
        assert_ne!(stream.atoms[token], stream.atoms[left[0]]);
        for (dest, src) in [
            (left[0], token),
            (left[1], token),
            (token, left[0]),
            (token, *right.last().unwrap()),
        ] {
            let mut bad = stream.clone();
            bad.atoms[dest] = stream.atoms[src];
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                Err(SnapshotError::Invalid)
            ));
        }
        // Both bases are valid calls of the same function, but the
        // captured locals of two activations must remain distinct.
        let mut bad = stream.clone();
        bad.atoms[a + 6..a + 10].copy_from_slice(&stream.atoms[b + 6..b + 10]);
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(
                &restored,
                "a.next().value===b.next().value && a.next().done && b.next().done"
            ),
            Value::Boolean(true)
        );
    }
}

/// Private saved references must use the name and a canonical scope
/// index. They cannot redirect a resumed assignment to a different name.
#[test]
fn saved_name_reference() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let owner = execute(
            &realm,
            "let x=1,y=7;function* g(){ x=yield y; } let a=g();a.next();a",
        );
        let Value::String(y) = execute(&realm, "'y'") else {
            panic!("expected name")
        };
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let slots = stream.slots(stream.frame(owner));
        let name = *slots.last().unwrap();
        let base = slots[slots.len() - 2];
        assert_eq!(stream.atoms[name], Atom::U8(5));
        assert_eq!(stream.atoms[base], Atom::U8(4));
        for (at, word) in [
            (name + 1, Atom::U32(y.index())),
            (base + 1, Atom::U64((-0.0_f64).to_bits())),
            (base + 1, Atom::U64(0.5_f64.to_bits())),
            (base + 1, Atom::U64(4_294_967_296.0_f64.to_bits())),
            (base + 1, Atom::U64(f64::NAN.to_bits())),
            (base + 1, Atom::U64(f64::INFINITY.to_bits())),
            (base + 1, Atom::U64(f64::from(u32::MAX).to_bits())),
        ] {
            let mut bad = stream.clone();
            bad.atoms[at] = word;
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                Err(SnapshotError::Invalid)
            ));
        }
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(&restored, "a.next(9).done && x===9 && y===7"),
            Value::Boolean(true)
        );
    }
}

/// Import must reject a parked brand with no saved table, even at zero frames.
#[test]
fn missing_frame_at_zero_usage() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    execute(&realm, "function* g(){} let a=g();a.next()");
    let mut stream = Stream::default();
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    assert_eq!(checkpoint.budget().used(Resource::Frames), 0);
    let brand = stream
        .atoms
        .windows(2)
        .rposition(|w| w == [Atom::U8(40), Atom::U8(2)])
        .unwrap();
    stream.atoms[brand + 1] = Atom::U8(0);
    assert!(matches!(
        run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)),
        Err(SnapshotError::Invalid)
    ));
}

/// A static method collision leaves the captured class binding uninitialized.
/// A static field collision happens after binding and preserves the usable class.
#[test]
fn suspended_class_keys() {
    replay(
        "
        const token = Symbol('');
        function* make(state) {
            try {
                class Inner {
                    [(state.read = () => Inner, token)] = class { static seen = this.name };
                    static before = (state.trace += 'A');
                    static [yield 'method']() {}
                    static [yield 'field'] = (state.trace += 'B');
                    [(state.trace += 'K', 'last')]() {}
                    static { state.trace += 'C' }
                }
            } catch (e) { state.trace += e.name }
        }
        function collision(state) {
            return { toString() { state.trace += 'P'; return 'prototype' } };
        }
        function uninitialized(state) {
            try { state.read(); return false }
            catch (e) { return e instanceof ReferenceError }
        }
        const early = {trace: ''}, late = {trace: ''};
        const a = make(early), b = make(late);
        a.next().value === 'method' && b.next().value === 'method'
        ",
        &[
            "uninitialized(early) && uninitialized(late) &&
             a.next(collision(early)).done && b.next('ok').value === 'field'",
            "early.trace === 'PTypeError' && uninitialized(early) &&
             uninitialized(late) && b.next(collision(late)).done",
            "const Saved = late.read(), nested = new Saved()[token];
             late.trace === 'PKABTypeError' && Saved.before === 'PKA' &&
             Saved === late.read() && Saved.name === 'Inner' && uninitialized(early) &&
             nested.seen === '[]' && nested.toString() === 'class { static seen = this.name }'",
        ],
    );
}

/// Eval in a class key captures private names before the class binding
/// initializes. Restore must also preserve the generator's argument aliases.
#[test]
fn suspended_private_eval_keys() {
    let setup = "
        function* define(n) {
            return class C {
                #x = 17;
                [yield eval('o => #x in o ? o.#x + ++n + arguments[0] : C')]() {}
            };
        }
        const one = define(3), two = define(7);
        const f = one.next().value, g = two.next().value;
        function pending(read) {
            try { read({}); return false }
            catch (e) { return e instanceof ReferenceError }
        }
        pending(f) && pending(g)";
    for mode in [
        "const mapped = true;",
        "'use strict'; const mapped = false;",
    ] {
        replay(
            &[mode, setup].concat(),
            &[
                "const A = one.next('key').value, a = new A;
                 f(a) === (mapped ? 25 : 24) && f({}) === A && pending(g)",
                "const B = two.next('key').value, b = new B;
                 g(b) === (mapped ? 33 : 32) && g(a) === B && f(b) === A",
                "f(a) === (mapped ? 27 : 25) && g(b) === (mapped ? 35 : 33)",
            ],
        );
    }
}

/// A derived generator method retains its home, private name and receiver
/// when both a default parameter and a yielded closure refer to them.
#[test]
fn suspended_method_and_receiver() {
    replay(
        "
        class Parent { read(){return this.id} }
        class Child extends Parent {
            #count=2;
            constructor(){ super(); this.id=7; }
            *walk(scale=this.#count) {
                yield () => this.#count++;
                return scale * (super.read()+this.#count);
            }
        }
        let obj=new Child(), iter=obj.walk(); true
        ",
        &[
            "let change=iter.next().value; change()===2",
            "let answer=iter.next(); answer.done && answer.value===20",
            "change()===3 && iter.next().done",
        ],
    );
}

/// Queued reactions may resume the same parked frame in order. Job and
/// frame counts remain independent across idle checkpoints.
#[test]
fn queued_generator_resumes() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            execute(
                &live,
                "
                let log='';
                function* g() {
                    try { log+=yield 1; log+=yield 2; }
                    catch (e) {log+=e;}
                    finally {log+='f';}
                }
                let a=g(), alias=a; a.next();
                Promise.resolve('n').then(v=>alias.next(v));
                Promise.resolve('e').then(v=>a.throw(v));
            ",
            );
            for (remaining, observe) in [
                (2, "log==='n' && a===alias"),
                (1, "log==='nef' && alias.next().done"),
            ] {
                let mut out = Output::new(encoding);
                let checkpoint = live.snapshot(&mut out).unwrap();
                assert_eq!(checkpoint.budget().used(Resource::Jobs), remaining);
                assert_eq!(checkpoint.budget().used(Resource::Frames), 1);
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                for realm in [&live, &restored] {
                    assert!(run(realm.run_next_job()).unwrap());
                    assert_eq!(execute(realm, observe), Value::Boolean(true));
                }
                let mut first = Output::new(encoding);
                let mut second = Output::new(encoding);
                let a = live.snapshot(&mut first).unwrap();
                let b = restored.snapshot(&mut second).unwrap();
                assert_eq!(first.bytes(), second.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(a.budget().used(resource), b.budget().used(resource));
                }
                assert_eq!(a.budget().used(Resource::Frames), remaining - 1);
                assert_eq!(a.budget().used(Resource::Jobs), remaining - 1);
            }
        }
    }
}

/// A parked chain of `yield*` delegates can point back to its outer generator.
/// Restore, exception propagation and destruction must keep guest depth off the native stack.
#[test]
fn deep_delegation_unwinds_after_restore() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            replay(
                "
                const depth = 256;
                let unwound = 0;
                function* delegate(level) {
                    try {
                        if (level > 0) yield* delegate(level - 1);
                        else yield outer;
                    } finally {
                        if (level !== unwound) throw 'out of order';
                        ++unwound;
                    }
                }
                const outer = delegate(depth - 1), alias = outer.next().value;
                alias === outer && unwound === 0",
                &["let caught;
                     try { alias.throw(outer); } catch (reason) { caught = reason; }
                     caught === outer && unwound === depth && outer.next().done"],
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A suspended compound assignment retains its already converted key.
/// Proxy traps and a restored class field distinguish same-description symbols.
#[test]
fn resolved_symbol_key_survives_restore() {
    replay(
        "let a=Symbol('x'), b=Symbol('x'), next=a, log='';
         let key={ [Symbol.toPrimitive](hint){ log+=hint; return next } };
         class Pair { [a]=2; [b]=3 }
         let target=new Pair();
         let p=new Proxy(target, {
             get(t,k){ log+=k===a?'g':'?'; return t[k] },
             set(t,k,v){ log+=k===a?'s':'?'; t[k]=v; return true },
             ownKeys(){ return [b,a] }
         });
         function* edit(){ return p[key] += yield 1 }
         let it=edit();
         it.next().value===1 && log==='stringg'",
        &[
            "next=b; let keys=Reflect.ownKeys(p);
             keys[0]===b && keys[1]===a && new Pair()[b]===3",
            "it.next(7).value===9 && target[a]===9 && target[b]===3 && log==='stringgs'",
        ],
    );
}

/// Both assignments retain the same receiver across await. Only += calls
/// `GetValue` and fixes the property key before another job changes it.
#[test]
fn awaiting_writes_share_a_mutable_key() {
    replay_steps(
        "const x=Symbol('k'), y=Symbol('k'), original={[x]:2, [y]:3};
         let log='', base=original;
         const key={name:x, [Symbol.toPrimitive](hint) {
             if (hint!=='string') throw 1;
             log+=this.name===x?'x':'y';
             return this.name;
         }};
         let index=key;
         async function add(){ return base[index] += await 4 }
         async function set(){ return base[index] = await 5 }
         Promise.resolve().then(()=>{
             log+='m';
             original[x]=100;
             key.name=y;
             base=index=null;
         });
         add().then(value=>{ log+='a'+value });
         set().then(value=>{ log+='s'+value });
         log==='x' && original[x]===2 && original[y]===3",
        &[
            Check::Jobs,
            Check::Script(
                "log==='xmya6s5' && original[x]===6 && original[y]===5
                 && base===null && index===null && key.name===y",
            ),
        ],
    );
}

/// A rejected await preserves its reason. On fulfillment `PutValue` rejects
/// a null base before converting the key. Neither path runs a guest hook.
#[test]
fn awaiting_write_to_null_skips_key_conversion() {
    replay_steps(
        "const reason={}, key={toString(){ log+='k'; throw 1 }};
         let log='';
         async function set(value) {
             try { null[key] = await value }
             catch(e) { log+=e===reason?'r':e instanceof TypeError?'n':'?' }
         }
         set(1);
         set(Promise.reject(reason));
         log===''",
        &[Check::Jobs, Check::Script("log==='nr'")],
    );
}

/// A saved index belongs to one invocation and its exact formal parameter.
/// Equal values do not authorize swapping cells or reattaching a deleted index.
#[test]
fn malformed_arguments() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(
            &realm,
            "
            function f(x,y){ return {args:arguments, read:()=>x+'|'+y}; }
            const a=f(17,17), b=f(17,17);
            delete a.args[0];
        ",
        );
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let cells: Vec<_> = stream.atoms.windows(5).enumerate().filter_map(|(at, row)| {
            matches!(row, [Atom::U8(6 | 11), Atom::U32(_), Atom::U32(_), Atom::U8(4), Atom::U64(bits)] if *bits == 17_f64.to_bits()).then_some(at)
        }).collect();
        let &[a, other, b, _] = cells.as_slice() else {
            panic!("expected four cells")
        };
        assert_eq!(stream.atoms[a + 2], stream.atoms[other + 2]);
        assert_ne!(stream.atoms[a + 2], stream.atoms[b + 2]);
        let deleted = *cells
            .iter()
            .find(|&&at| stream.atoms[at] == Atom::U8(6))
            .unwrap();
        let bindings: Vec<_> = stream.atoms.windows(4).enumerate().filter_map(|(at, row)| {
            matches!(row, [Atom::U8(6), scope, Atom::U32(_), Atom::U32(_)] if *scope == stream.atoms[b+2]).then_some(at + 3)
        }).collect();
        let &[x, y] = bindings.as_slice() else {
            panic!("expected two mappings")
        };

        for (at, field) in [
            (deleted, Atom::U8(11)),            // absent descriptor
            (a + 1, stream.atoms[b + 1]),       // forward link
            (b + 1, stream.atoms[deleted + 1]), // unrelated owner
            (a + 2, Atom::U32(0)),              // global scope
            (b + 2, stream.atoms[a + 2]),       // wrong invocation
            (b + 4, Atom::U64(0)),              // descriptor/value disagreement
            (x, stream.atoms[y]),               // duplicate binding
            (y, stream.atoms[b + 1]),           // property used as a cell
        ] {
            let mut bad = stream.clone();
            bad.atoms[at] = field;
            let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut bad));
            if at == y {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ));
            } else {
                assert!(
                    matches!(result, Err(SnapshotError::Invalid)),
                    "field {at} got {:?}",
                    result.err()
                );
            }
        }
        let mut swapped = stream.clone();
        swapped.atoms.swap(x, y);
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut swapped)),
            Err(SnapshotError::Invalid)
        ));

        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(
                &restored,
                "a.args[0]=1; a.args[1]=2; b.args[0]=3; a.read()==='17|2' && b.read()==='3|17'"
            ),
            Value::Boolean(true)
        );
    }
}

/// Unmapped arguments must retain their own permanent poison accessor.
/// Two equal callable handles cannot replace the intrinsic thrower.
#[test]
fn malformed_unmapped_callee() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let Value::Object(f) = execute(
        &realm,
        "function f(){'use strict';return arguments} const args=f(); f",
    ) else {
        panic!()
    };
    let Value::Object(args) = execute(&realm, "args") else {
        panic!()
    };
    let mut stream = Stream::default();
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    let at = stream
        .atoms
        .windows(12)
        .position(|w| {
            matches!(w, [
        Atom::U8(5), Atom::U32(id), Atom::U8(5), Atom::U32(_),
        Atom::U8(1), Atom::U8(0), Atom::U8(0), Atom::U8(1),
        Atom::U8(1), Atom::U32(get), Atom::U8(1), Atom::U32(set),
    ] if *id==args.index() && get==set)
        })
        .unwrap();
    for offset in [5, 6, 9] {
        let mut bad = stream.clone();
        if offset == 9 {
            bad.atoms[at + 9] = Atom::U32(f.index());
            bad.atoms[at + 11] = Atom::U32(f.index());
        } else {
            bad.atoms[at + offset] = Atom::U8(1);
        }
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
    }
    let copy = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
    assert_eq!(
        execute(
            &copy,
            "try { args.callee; false } catch(e) {e instanceof TypeError}"
        ),
        Value::Boolean(true)
    );
}

/// An omitted rightmost duplicate never aliases an earlier argument. Deleting or
/// redefining an index detaches it permanently, even across another restore.
#[test]
fn argument_aliases_survive_restore() {
    replay(
        "function pair(x,x){
             const args=arguments;
             arguments=null;
             return {args, read:()=>x, set:v=>x=v};
         }
         const a=pair(1,2), b=pair(3), c=pair(4,5), d=pair(6,7);
         const later={a};
         a.set(later); a.args.callee=0; a.args.length=0;
         c.args[1]=88888888888888888888n;
         a.args[1]===later && b.read()===undefined && c.read()===c.args[1]",
        &[
            "b.set(42); b.args[1]=21;
             c.set(d.args);
             Object.defineProperty(c.args, '1', { writable: false });
             Object.defineProperty(d.args, '1', {get(){return a.args[1]}});
             delete a.args[1];
             b.args[0]===3 && b.read()===42 && c.args[1]===d.args && d.read()===7",
            "a.args[1]=c.args; c.set(a); d.set(99999999999999999999n);
             a.args[0]===1 && a.args.callee===0 && a.args.length===0 &&
             a.read().a===a && c.read()===a && c.args[1]===d.args &&
             d.args[1]===c.args && d.read()===99999999999999999999n",
            "Object.defineProperty(c.args,'1',{ writable: true }); c.args[1]=false;
             a.read()===later && c.read()===a && d.args[1][1]===false",
        ],
    );
}

/// Neither the heap state nor the frame tag can turn an async generator
/// into a synchronous one. The retained instruction fixes that role.
#[test]
fn forged_generator_role() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, "let a=(async function*(){yield 42})();");
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let frames = stream.frames(1);
        assert_eq!(frames.len(), 1);
        let slot = stream
            .atoms
            .windows(2)
            .rposition(|w| w == [Atom::U8(41), Atom::U8(0)])
            .unwrap();
        for (brand, state, role) in [(40, 0, 0), (41, 0, 0), (41, 1, 1), (41, 2, 1), (41, 5, 1)] {
            let mut bad = stream.clone();
            bad.atoms[slot] = Atom::U8(brand);
            bad.atoms[slot + 1] = Atom::U8(state);
            bad.atoms[frames[0] + 3] = Atom::U8(role);
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                Err(SnapshotError::Invalid)
            ));
        }
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        execute(
            &restored,
            "let result=0; a.next().then(v=>{result=v.value})",
        );
        assert!(run(restored.run_next_job()).unwrap());
        assert!(run(restored.run_next_job()).unwrap());
        assert!(!run(restored.run_next_job()).unwrap());
        assert_eq!(execute(&restored, "result"), Value::Number(42.0));
    }
}

/// Dormant async arrows may await their own result. Other operations
/// sharing the same source must still resume independently, in order.
#[test]
fn await_aliases_and_dormant_self_reference() {
    replay_steps(
        "
        let log='', gate=Promise.withResolvers();
        const self=(async()=>{await 0; await self; log+='x'})();
        const first=(async n=>{log+='a'; return n+await gate.promise})(3);
        const second=(async()=>{try{return await gate.promise}finally{log+='b'}})();
        first.then(n=>log+=n); second.then(n=>log+=n);
        log==='a'",
        &[
            Check::Jobs,
            Check::Script("gate.resolve(4); log==='a'"),
            Check::Jobs,
            Check::Script("log==='ab74'"),
        ],
    );
}

/// Each private pair belongs to one reaction, both while dormant and
/// when ready. No guest reference, including a typed target, can name it.
#[test]
fn await_handlers_are_private_and_paired() {
    use Atom::{U8, U32};
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(f) = execute(
            &realm,
            "
            let gate=Promise.withResolvers(), log='';
            let wait=async x=>{await gate.promise; log+=x};
            wait('a'); wait('b');
            let f=()=>{log+='c'};
            let bound=f.bind(null), proxy=new Proxy(f,{});
            let weak=new WeakRef(f), registry=new FinalizationRegistry(f);
            gate.promise.then(f); f",
        ) else {
            panic!("missing guest handler")
        };
        let function = U32(f.index());
        for ready in [false, true] {
            if ready {
                execute(&realm, "gate.resolve(3)");
            }
            let mut stream = Stream::default();
            let checkpoint = realm.snapshot(&mut stream).unwrap();
            let reactions: Vec<_> = stream
                .atoms
                .windows(5)
                .enumerate()
                .filter_map(|(at, w)| match w {
                    [U8(1), U32(a), U8(1), U32(b), U8(0)] if a < b => Some(at),
                    _ => None,
                })
                .collect();
            let [first, second] = reactions.as_slice() else {
                panic!("unexpected pairs {reactions:?}")
            };
            let owner = stream.atoms[first + 1];
            let peer = stream.atoms[first + 3];
            let reference = SnapshotError::Record(SnapshotRecordError::Reference);
            let reject =
                |edits: &[(usize, Atom)]| stream.reject(&policy, &checkpoint, edits, &reference);
            // Without a result capability neither handler may be omitted.
            for handler in [*first, first + 2] {
                let mut missing = stream.clone();
                missing.atoms.remove(handler + 1);
                missing.reject(&policy, &checkpoint, &[(handler, U8(0))], &reference);
            }
            reject(&[(first + 1, peer), (first + 3, owner)]);
            reject(&[(second + 3, peer)]);
            reject(&[(second + 1, owner), (second + 3, peer)]);
            reject(&[(first + 1, function), (first + 3, function)]);
            let invalid = SnapshotError::Invalid;
            for (target, expected) in [
                (stream.unique(&[U8(13), function, U32(0)]) + 1, &invalid),
                (
                    stream.unique(&[U8(82), U8(1), U8(1), function]) + 3,
                    &reference,
                ),
                (stream.unique(&[U8(53), U8(6), function]) + 2, &invalid),
                (stream.unique(&[U8(54), function]) + 1, &invalid),
                (
                    stream.unique(&[U8(1), function, U8(0), U8(1)]) + 1,
                    &reference,
                ),
            ] {
                for hidden in [owner, peer] {
                    stream.reject(&policy, &checkpoint, &[(target, hidden)], expected);
                }
            }
            let resumed = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
            if !ready {
                execute(&resumed, "gate.resolve(3)");
            }
            for _ in 0..3 {
                assert!(run(resumed.run_next_job()).unwrap());
            }
            assert!(!run(resumed.run_next_job()).unwrap());
            assert_eq!(execute(&resumed, "log==='abc'"), Value::Boolean(true));
        }
    }
}

/// Requests keep their issuance order and own distinct unused promise
/// results, even across generator queues and a suspended async function.
#[test]
fn queued_results_have_one_owner() {
    use Atom::{U8, U32};
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(marker) = execute(
            &realm,
            "
            let gate=Promise.withResolvers(), x={};
            async function* make(){yield await gate.promise}
            let g=make(), h=make();
            let a=g.next(x), b=h.next(x), c=g.return(x);
            let d=(async()=>await gate.promise)();
            a.then(()=>{}); Promise.resolve().then(()=>{}); x",
        ) else {
            panic!("missing marker")
        };
        let mut results = Vec::new();
        for name in ["a", "b", "c", "d"] {
            let Value::Object(result) = execute(&realm, name) else {
                panic!("missing {name}")
            };
            results.push(U32(result.index()));
        }
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Jobs), 4);
        let requests: Vec<_> = stream
            .atoms
            .windows(5)
            .enumerate()
            .filter_map(|(at, w)| {
                matches!(w, [U8(0|1), U8(6), U32(id), U32(_), U32(_)] if *id == marker.index())
                    .then_some(at)
            })
            .collect();
        let [a, c, b] = requests.as_slice() else {
            panic!("unexpected requests {requests:?}")
        };
        let reference = SnapshotError::Record(SnapshotRecordError::Reference);
        let reject =
            |edits: &[(usize, Atom)]| stream.reject(&policy, &checkpoint, edits, &reference);
        reject(&[(a + 2, results[0])]);
        reject(&[(a + 1, U8(8)), (a + 2, U32(u32::MAX))]);
        reject(&[(b + 3, stream.atoms[a + 3]), (b + 4, stream.atoms[a + 4])]);
        reject(&[
            (a + 3, stream.atoms[c + 3]),
            (a + 4, stream.atoms[c + 4]),
            (c + 3, stream.atoms[a + 3]),
            (c + 4, stream.atoms[a + 4]),
        ]);
        for other in [results[1], results[2], results[3]] {
            let resolve = stream.unique(&[U8(15), U8(0), other, U32(0)]) + 2;
            let rejected = stream.unique(&[U8(15), U8(1), other, U32(0)]) + 2;
            reject(&[(resolve, results[0]), (rejected, results[0])]);
            reject(&[(resolve + 1, U32(1)), (rejected + 1, U32(1))]);
        }
        let mut ceiling = policy.clone();
        ceiling.set(Resource::Jobs, Limit::Finite(3));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut stream.clone()
            )),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        ceiling.set(Resource::Jobs, Limit::Finite(4));
        let resumed = run(Realm::restore(&Local, &ceiling, &checkpoint, &mut stream)).unwrap();
        let program = run(compile(
            &Local,
            "try {gate.resolve(1)} catch(e) {}",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert!(matches!(
            run(resumed.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
    }
}

/// Waiting next, return and throw requests preserve order and object
/// identity across every idle cut, including return after completion.
#[test]
fn executing_and_draining_requests() {
    replay_steps(
        "
        let gate=Promise.withResolvers(), item={}, got='', closed=0;
        async function* make(n=4) {
            try { n+=await gate.promise; yield n; }
            finally { closed++; }
        }
        let a=make(), alias=a;
        a.next().then(x=>{if(!x.done && x.value===7) got+='n'});
        alias.return(item).then(x=>{if(x.done && x.value===item) got+='r'});
        a.throw(item).catch(x=>{if(x===item) got+='t'});
        a.next().then(x=>{if(x.done && x.value===undefined) got+='d'});
        closed===0",
        &[
            Check::Script("gate.resolve(3); a===alias && got===''"),
            Check::Jobs,
            Check::Script("got==='nrtd' && closed===1"),
            Check::Script("a.return(42).then(x=>{if(x.done&&x.value===42) got+='z'}); true"),
            Check::Jobs,
            Check::Script("got==='nrtdz' && closed===1"),
        ],
    );
}

/// A parked assignment retains the with environment and its original value.
/// Mask changes affect fresh lookups. Strict writes recheck property existence.
#[test]
fn suspended_with_references() {
    replay(
        "
        let x = 11, object = { x: 7 }, make;
        with (object) {
            make = function*() {
                'use strict';
                x += yield 2;
                return x;
            };
        }
        let a = make(), b = make();
        a.next().value === 2 && b.next().value === 2",
        &[
            "object.x = 99;
             object[Symbol.unscopables] = { x: true };
             let result = a.next(5);
             result.done && result.value === 11 && x === 11 && object.x === 12",
            "delete object.x;
             let missing = false;
             try { b.next(5); } catch (e) { missing = e instanceof ReferenceError; }
             missing && b.next().done && x === 11 && !('x' in object)",
        ],
    );
}

/// A sloppy for-in initializer captures its reference before yield. The
/// first iteration then resolves the same name again (ECMA-262 B.3.5).
#[test]
fn parked_with_initializer_rechecks_only_the_iteration() {
    replay(
        "
        const object = { x: 2 };
        function* run() {
            var x = 1;
            with (object) for (var x = (yield 9) in { key: true }) yield x;
            return x;
        }
        const g = run();
        g.next().value === 9",
        &[
            "delete object.x;
             object[Symbol.unscopables] = { x: true };
             g.next(3).value === 'key' && object.x === 3",
            "const last = g.next(); last.done && last.value === 'key' && object.x === 3",
        ],
    );
}

/// Both parked completions refer to the same private receiver. Restoring
/// between resumes must preserve the iterator position, `RegExp` index and
/// constructor links while distinguishing a pending throw from a return.
#[test]
fn parked_completions_share_live_heap_links() {
    replay(
        "
        class Counter {
            #n = 0;
            mark(digit) {
                this.#n = this.#n * 10 + digit;
                return this.#n;
            }
        }
        const Create = new Proxy(Counter.bind(null), {});
        const cell = new Counter(), alias = cell;
        const values = new Map([[cell, cell], ['other', cell]]).values();
        const digit = /[24]/g;
        let count = 0;
        function* read(x) {
            try { yield x; return null; }
            finally {
                if (yield values.next().value) count = x.mark(+digit.exec('42')[0]);
            }
        }
        const a = read(alias), b = read(cell);
        a.next().value === cell && b.next().value === cell &&
        a.return(cell).value === alias && b.throw(alias).value === cell && count === 0",
        &[
            "let caught = false;
             try { b.next(true); } catch (err) { caught = err === cell; }
             caught && b.next().done && count === 4 && digit.lastIndex === 1",
            "const result = a.next(true);
             result.done && result.value === alias && alias === cell && count === 42 &&
             digit.lastIndex === 2 && values.next().done && Counter.prototype.mark.call(new Create(), 3) === 3",
        ],
    );
}
