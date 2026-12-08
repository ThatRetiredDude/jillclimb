//! Exercise iterator joins through the public compiler and interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Missing separators become a comma. Only nullish source elements
/// disappear, and UTF-16 code units, including lone surrogates, survive.
#[test]
fn primitive_spellings() {
    check(
        r#"
        const nil = {toString(){return null}}, missing = {toString(){return undefined}};
        const source = [1,null,undefined,false,-0,0n,76543210987654321n,nil,missing];
        const got = source.values().join();
        got === '1,,,false,0,0,76543210987654321,null,undefined' &&
            [null,undefined].values().join('\ud800') === '\ud800' &&
            ['x','y'].values().join(missing) === 'xundefinedy' &&
            [1,2].values().join(null) === '1null2' &&
            [].values().join(123n) === '' && [true].values().join() === 'true' &&
            Iterator.from('a💡b').join(' ') === 'a 💡 b'
    "#,
    );
}

/// Convert the separator before reading next and each value before the
/// next step. Cache the method and never read the final value or return.
#[test]
fn observable_order() {
    check(
        r#"
        let log='', n=0, marker={};
        const op = Iterator.prototype.join;
        const separator = { [Symbol.toPrimitive](hint) {log+=hint; return '/'} };
        const source = new Proxy({}, {get(t, k, r) {
            if (k!=='next' || r!==source) throw marker;
            log+='N';
            return function() {
                if(this!==source || arguments.length) throw marker;
                let i=++n;
                return {
                    get done(){log+='D'; return i>2},
                    get value(){
                        if(i>2)throw marker;
                        log+='V';
                        return { toString(){log+='T';return i} };
                    }
                }
            };
        }});
        op.call(source,separator)==='1/2' && log==='stringNDVTDVTD'
    "#,
    );
}

/// Conversion failures close once even before next is acquired.
/// A close error cannot replace the original abrupt completion.
#[test]
fn conversion_failures() {
    check(
        r#"
        const op = Iterator.prototype.join, marker={}, other={};
        const bad={toString(){throw marker}};
        let log='', caught=0, steps=0, value=bad;
        const src={
            get next(){log+='N';return function(){
                if(++steps>2)throw other;
                log+='V';return { value }
            }},
            get return(){
                log+='R';
                return function(){log+='C';if(this!==src || arguments.length)throw 4;throw other};
            }
        };
        try{op.call(null,bad)}catch(e){if(e instanceof TypeError)caught++}
        try{op.call(src,bad)}catch(e){if(e===marker)caught++}
        try{op.call(src,Symbol())}catch(e){if(e instanceof TypeError)caught++}
        try{op.call(src)}catch(e){if(e===marker)caught++}
        value=Symbol();
        try{op.call(src)}catch(e){if(e instanceof TypeError)caught++}
        log==='RCRCNVRCNVRC' && caught===5
    "#,
    );
}

/// An error in acquisition, stepping or an iterator result getter
/// propagates directly without reading the return method.
#[test]
fn step_failures() {
    check(
        r#"
        let caught=0, closed=0, marker={};
        const op = Iterator.prototype.join;
        for (let step = 0; step < 6; ++step) {
            const src={
                get next(){
                    if(step===0)throw marker;
                    if(step===1)return 8;
                    return function(){
                        if(step===2)throw marker;
                        if(step===3)return null;
                        return {get done(){if(step===4)throw marker},get value(){throw marker}};
                    }
                },
                get return(){closed++}
            };
            try{op.call(src)}
            catch(e){
                if(step===1 || step===3) { if(e instanceof TypeError)caught++ }
                else if(e===marker)caught++
            }
        }
        caught===6 && closed===0
    "#,
    );
}

/// Recursive guest conversions use VM frames. A single enabled quota
/// remains terminal through the iterator even under the permissive preset.
#[test]
fn nested_joins() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
                function join(n) {
                    if(n===0)return 'x';
                    const item = {toString(){return join(n-1)}};
                    return [n,item].values().join('')
                }
                let ok=false;
                try {ok=join(32).length===56} catch(e){}
                ok
            "#;
            check(source);
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(12));
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Each separator contributes to the output reservation. An oversized
/// result must exhaust the host's memory limit outside guest catch.
#[test]
fn result_memory_limit() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(8 * 1024 * 1024));
    for (separator, succeeds) in [("'.'", true), ("sep", false)] {
        let source = format!(
            "const sep = '.'.repeat(8192), input = new Array(600).values();
             let ok = false;
             try {{ ok = input.join({separator}).length === 599 * {separator}.length; }}
             catch (error) {{}}
             ok"
        );
        let code = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let limited = Realm::new(&Local, &policy);
        let outcome = run(limited.execute(&code));
        if succeeds {
            assert_eq!(outcome.unwrap(), Value::Boolean(true));
        } else {
            assert!(matches!(
                outcome,
                Err(ExecutionError::Fault(Fault::Exhausted(
                    Resource::MemoryBytes
                )))
            ));
            let full = Realm::new(&Local, &Policy::permissive());
            assert_eq!(run(full.execute(&code)).unwrap(), Value::Boolean(true));
        }
    }
}
