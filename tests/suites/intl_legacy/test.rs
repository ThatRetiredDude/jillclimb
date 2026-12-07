//! Chaining and unwrapping through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn exercise(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Both constructors use the same immutable symbol property. Already
/// initialized formatters continue to use their own slots and bound function.
#[test]
fn chain() {
    exercise(
        r"
        var d = Object.create(Intl.DateTimeFormat.prototype);
        var n = new Intl.NumberFormat('en',{ minimumFractionDigits: 2 });
        var orig = n.format;
        var a = Intl.DateTimeFormat.call(d,'en',{year:'numeric'});
        var b = Intl.NumberFormat.call(n,'en',{ minimumFractionDigits: 3 });
        var key = Object.getOwnPropertySymbols(d)[0];
        var desc = Object.getOwnPropertyDescriptor(d,key);
        var twice;
        try { Intl.DateTimeFormat.call(d); } catch(err) { twice = err; }
        a===d && b===n && Object.getOwnPropertySymbols(n)[0]===key &&
            key.description==='IntlLegacyConstructedSymbol' && Symbol.keyFor(key)===undefined &&
            !desc.configurable && !desc.enumerable && !desc.writable &&
            desc.value.format===d.format && d.resolvedOptions().year==='numeric' &&
            d.format(0)==='1970' && n.format===orig && n.format(0)==='0.00' &&
            n[key].format(0)==='0.000' && twice instanceof TypeError;
        ",
    );
}

/// Only the original getter and resolved options unwrap. Range and parts
/// methods reject missing slots before invoking any coercion or accessor.
#[test]
fn strict_brands() {
    exercise(
        r"
        function check(ctor) {
            var wrapper = Object.create(ctor.prototype);
            ctor.call(wrapper,'en');
            var key = Object.getOwnPropertySymbols(wrapper)[0];
            var foreign = Object.create(ctor.prototype);
            Object.defineProperty(foreign,key,{ value: wrapper });
            var poison = {valueOf(){throw 9;}}, count=0;
            try { wrapper.formatToParts(poison); } catch(e) { if(e instanceof TypeError) count++; }
            try { wrapper.formatRange(poison,poison); } catch(e) { if(e instanceof TypeError) count++; }
            try { wrapper.formatRangeToParts(poison,poison); } catch(e) { if(e instanceof TypeError) count++; }
            try { foreign.format; } catch(e) { if(e instanceof TypeError) count++; }
            return count===4 && wrapper.resolvedOptions().locale==='en';
        }
        check(Intl.DateTimeFormat) && check(Intl.NumberFormat);
        ",
    );
}

/// Proxy effects follow option conversion and ordinary instance checks.
/// Replacing public methods or adding a custom instance hook cannot skip them.
#[test]
fn intercepted() {
    exercise(
        r"
        var C = Intl.DateTimeFormat, trace = '', define = Reflect.defineProperty;
        var base = Object.create(C.prototype), key;
        var obj = new Proxy(base,{
            getPrototypeOf(t){trace+='p'; return C.prototype;},
            defineProperty(t,k,d){
                trace+='d';
                if(d.enumerable || d.configurable || d.writable || typeof k!=='symbol') throw 1;
                key=k;
                return define(t,k,d);
            },
            get(t,k,r){trace+='g'; if(k!==key || r!==obj) throw 2; return base[key];}
        });
        function poison(){throw 3;}
        Object.defineProperty(C,Symbol.hasInstance,{ value: poison });
        Reflect.get = Reflect.getPrototypeOf = Reflect.defineProperty = poison;
        var options = {get year(){trace+='y';return 'numeric';}};
        var result = C.call(obj,'en',options);
        var format = Object.getOwnPropertyDescriptor(C.prototype,'format').get.call(obj);
        var resolved = C.prototype.resolvedOptions.call(obj);
        result===obj && trace==='ypdpgpg' && format(0)==='1970' && resolved.year==='numeric';
        ",
    );
}

/// Restored aliases, fallback properties and bound functions retain
/// their identities, including when the global Intl binding is replaced.
#[test]
fn restore() {
    let policy = Policy::default();
    let before = run(compile(
        &Local,
        r"
        var C=Intl.DateTimeFormat, N=Intl.NumberFormat;
        var a=Object.create(C.prototype), b=Object.create(N.prototype);
        var d=C.call(a,'en',{year:'numeric'});
        var key=Object.getOwnPropertySymbols(d)[0], fn=d.format;
        Intl={};
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let after = run(compile(
        &Local,
        r"
        N.call(b,'en',{ minimumFractionDigits: 1 });
        a===d && d[key].format===fn && d.format===fn && fn(0)==='1970' &&
            d.resolvedOptions().year==='numeric' && Object.getOwnPropertySymbols(b)[0]===key &&
            b.format===b[key].format && b.format(7)==='7.0';
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&before)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for current in [&realm, &restored] {
            assert_eq!(run(current.execute(&after)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Failed initialization precedes prototype checks. The fallback property
/// cannot bypass a rejecting, throwing or dishonest proxy.
#[test]
fn refused() {
    exercise(
        r"
        function check(C) {
            var base = Object.create(C.prototype), mode=0, trace='', n=0;
            var x=new Proxy(base,{
                getPrototypeOf(t){trace+='p'; return C.prototype;},
                defineProperty(t,k,d){trace+='d'; if (mode===1) throw 8; return mode===2;}
            });
            try {C.call(x,'en',{get localeMatcher(){throw 7;}});}
            catch(e){if (e===7 && trace==='') n++;}
            try {C.call(x);} catch(e){if (e instanceof TypeError) n++;}
            mode=1;
            try {C.call(x);} catch(e){if (e===8) n++;}
            mode=2;
            try {C.call(x);} catch(e){if (e instanceof TypeError) n++;}
            return n===4 && trace==='pdpdpd' && !Object.getOwnPropertySymbols(base).length;
        }
        check(Intl.DateTimeFormat) && check(Intl.NumberFormat);
        ",
    );
}

/// Proxy re-entry stores each continuation in a guest frame. A frame
/// limit terminates the operation outside guest exception handlers.
#[test]
fn reentry() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = r"
                var C = Intl.NumberFormat, n = 0;
                var x = Object.create(C.prototype);
                C.call(x,'en',{ maximumFractionDigits: 0 });
                var w = new Proxy(x,{
                    getPrototypeOf(t) {
                        n++;
                        if (n<120) C.prototype.resolvedOptions.call(w);
                        return C.prototype;
                    }
                });
                try {C.prototype.resolvedOptions.call(w);} catch(e) {n=-1;}
                n===120;
            ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(100));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
