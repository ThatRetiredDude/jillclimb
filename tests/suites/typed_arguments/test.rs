//! Typed index operands with observable conversions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// Brand and bounds failures precede callbacks, proxy traps, species reads
/// and argument coercion. A tracking view at the buffer end is still valid.
#[test]
fn receiver_checks_precede_guest_effects() {
    cases(&["const b = new ArrayBuffer(4, {maxByteLength: 4});
         const fixed = new Uint16Array(b, 2, 1), tracking = new Uint16Array(b, 2);
         function fail() { throw 17; }
         fail.valueOf = fail;
         function rejected(receiver) {
             for (const method of [fixed.every, fixed.map, fixed.at, fixed.with, fixed.keys]) {
                 try { method.call(receiver, fail); return false; }
                 catch (e) { if (!(e instanceof TypeError)) return false; }
             }
             return true;
         }
         Object.defineProperty(fixed, 'constructor', {get: fail});
         const unbranded = rejected(new Proxy(fixed, {get: fail}));
         b.resize(2);
         const shrunk = rejected(fixed) && tracking.every(fail)
             && tracking.map(fail).length === 0 && tracking.indexOf(0, fail) === -1
             && tracking.keys().next().done;
         b.resize(4);
         const recovered = fixed.at({valueOf() { return 0; }}) === 0;
         b.transfer();
         unbranded && shrunk && recovered && rejected(fixed) && rejected(tracking)"]);
}

/// Searches preserve the original length. After coercion removes an
/// element, includes compares undefined and the index methods skip it.
#[test]
fn missing_positions() {
    cases(&[
        "var b=new ArrayBuffer(3,{ maxByteLength: 4 }); var a=new Uint8Array(b); \
         var from={ valueOf:function(){ b.resize(1); return 0; } }; \
         var present=a.includes(undefined,from); b.resize(3); \
         present && a.indexOf(undefined,from)===-1",
        "var b=new ArrayBuffer(2,{ maxByteLength: 8 }); var a=new Int8Array(b); \
         a[1]=7; var from={ valueOf:function(){b.resize(8);a[4]=5;return -1;} }; \
         a.indexOf(7,from)===1 && a[4]===5",
        "var a=new BigInt64Array([1n,2n]);var i={ valueOf:function(){a.buffer.transfer();return 1;} }; \
         a.lastIndexOf(undefined,i)===-1",
        "var a=new Float32Array([1.5,2.25]); a.at({valueOf:function(){a[1]=9;return -1;}})===9 && \
         a.at({valueOf:function(){a.buffer.transfer();return 0;}})===undefined",
        "var a=new Uint8Array(0);var i={valueOf:function(){throw 7;}};var n; \
         try { a.at(i); } catch(e){n=e;} \
         n===7 && !a.includes(1,i) && a.lastIndexOf(undefined,i)===-1 && a.indexOf(1,i)===-1",
    ]);
}

/// Index coercion precedes value coercion. Bounds are checked afterward
/// and the new view retains its original size when the source changes size.
#[test]
fn replacement() {
    cases(&[
        "var b=new ArrayBuffer(2,{ maxByteLength: 3 });var a=new Uint8Array(b); var order=''; \
         var i={valueOf:function(){order+='i';b.resize(3);return -1;}}; \
         var v={valueOf:function(){order+='v';a[0]=1;return 7;}}; \
         var r=a.with(i,v); order==='iv' && r.length===2 && r[0]===1 && r[1]===7 && a[1]===0",
        "var b=new ArrayBuffer(1,{ maxByteLength: 2 });var a=new Uint8Array(b); \
         var r=a.with(1,{ valueOf:function(){b.resize(2);return 9;} }); \
         r.length===1 && r[0]===0 && a[1]===0",
        "var b=new ArrayBuffer(0,{ maxByteLength: 2 }), a=new Uint8Array(b), err; \
         var v={valueOf(){b.resize(2);return 9}}; \
         var r=a.with(-0.5,v); b.resize(0); \
         try { a.with(-1,v); } catch(e) {err=e} \
         r.length===0 && err instanceof RangeError && a.length===2",
        "var b=new ArrayBuffer(8,{ maxByteLength: 16 }), a=new BigInt64Array(b); a[0]=7n; \
         var r=a.with(1,{valueOf(){b.resize(16);return 9n}}); \
         r.length===1 && r[0]===7n && a[0]===7n && a[1]===0n",
        "const b = new ArrayBuffer(16, {maxByteLength: 24}), a = new BigInt64Array(b); \
         a[0] = 11n; a[1] = 12n; \
         const r = a.with(-2.9, {valueOf(){ b.resize(24); return 42n; }}); \
         r.length === 2 && r[0] === 42n && r[1] === 12n && a.length === 3 && a[0] === 11n",
        "var b=new ArrayBuffer(1,{ maxByteLength: 2 }), a=new Uint8Array(b,0,1), err; \
         try { a.with(0,{valueOf(){b.resize(0);return 9}}); } catch(e) {err=e} \
         err instanceof RangeError",
        "var b=new ArrayBuffer(16,{ maxByteLength: 16 }); var a=new Float64Array(b); \
         var r=a.with(0,{valueOf:function(){b.resize(8);return 1;}}); \
         r.length===2 && r[0]===1 && Number.isNaN(r[1])",
        "var b=new ArrayBuffer(16,{ maxByteLength: 16 }); var a=new BigUint64Array(b), err; \
         try{a.with(0,{valueOf:function(){b.resize(8);return 1n;}});}catch(e){err=e;} \
         err instanceof TypeError && a.length===1 && a[0]===0n",
        "var a=new Uint8Array([1]),err;try {a.with(999,{valueOf:function(){throw 17;}});}catch(e){err=e;} err===17",
        "var a=new Int16Array([1]),r;try{ a.with(0,{valueOf:function(){a.buffer.transfer();return 2;}}); } \
         catch(e){r=e;} r instanceof RangeError",
    ]);
}

/// Invalid receivers fail before any index conversion. Regrowing a
/// fixed-length view makes its original indices usable again.
#[test]
fn validate_before_conversion() {
    cases(&[r#"
        const b = new ArrayBuffer(4, {maxByteLength: 4});
        const fixed = new Uint8Array(b, 2, 2);
        let calls = 0;
        const from = { valueOf() { ++calls; return 0; } };
        function rejected(receiver) {
            try { Uint8Array.prototype.indexOf.call(receiver, 0, from); }
            catch (e) { return e instanceof TypeError; }
            return false;
        }
        const invalid = rejected(null) && rejected(new Proxy(fixed, {}));
        b.resize(3);
        const short = rejected(fixed);
        b.resize(4);
        invalid && short && calls === 0 && fixed.indexOf(0, from) === 0 && calls === 1
    "#]);
}

/// An index must convert to `Number` even on a `BigInt` view. Failure
/// prevents value conversion and preserves the original element.
#[test]
fn invalid_bigint_index() {
    cases(&[r#"
        const a = new BigInt64Array([2n]);
        let log = '';
        const index = { [Symbol.toPrimitive](hint) { log += hint; return 0n; } };
        const value = { valueOf() { log += 'value'; return 7n; } };
        let rejected = false;
        try { a.with(index, value); }
        catch (e) { rejected = e instanceof TypeError; }
        rejected && log === 'number' && a[0] === 2n
    "#]);
}

/// Nested index conversions keep their captured lengths. Search
/// compares the original needle without invoking its coercion hooks.
#[test]
fn nested_search() {
    cases(&[r#"
        const b = new ArrayBuffer(1, {maxByteLength: 2});
        const a = new Uint8Array(b);
        let log = '';
        const grow = { valueOf() { log += 'g'; b.resize(2); a[1] = 8; return 1; } };
        const from = { valueOf() {
            log += 'f';
            if (a.at(grow) !== undefined) throw 1;
            return 0;
        }};
        const needle = { valueOf() { throw 2; } };
        !a.includes(8, from) && a.at(1) === 8 && log === 'fg' &&
            !a.includes(needle) && a.indexOf(needle) === -1 && a.lastIndexOf(needle) === -1
    "#]);
}

/// After either restore, the budget for a first-element match still
/// stops a resumed full scan outside the guest catch and retires the realm.
#[test]
fn restored_search_fuel() {
    for policy in [Policy::default(), Policy::permissive()] {
        let code = |source: &str| {
            run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap()
        };
        let setup = code(
            r#"
            const a = new Uint8Array(1024);
            const from = { valueOf() { a[0] = 7; return 0; } };
            function search(n) {
                try { return a.includes(n, from); }
                catch (e) { return -1; }
            }
        "#,
        );
        let hit = code("search(7)");
        let miss = code("search(8)");
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let saved = [Encoding::Fixed, Encoding::Varint].map(|encoding| {
            let mut bytes = Output::new(encoding);
            let checkpoint = live.snapshot(&mut bytes).unwrap();
            (bytes, checkpoint)
        });
        assert_eq!(run(live.execute(&hit)).unwrap(), Value::Boolean(true));
        let after = live.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        let mut limited = policy.clone();
        limited.set(
            Resource::Fuel,
            Limit::Finite(after.budget().used(Resource::Fuel)),
        );
        for (bytes, checkpoint) in saved {
            let restore = |ceiling: &Policy| {
                run(Realm::restore(
                    &Local,
                    ceiling,
                    &checkpoint,
                    &mut bytes.input(),
                ))
                .unwrap()
            };
            assert_eq!(
                run(restore(&policy).execute(&miss)).unwrap(),
                Value::Boolean(false)
            );
            assert_eq!(
                run(restore(&limited).execute(&hit)).unwrap(),
                Value::Boolean(true)
            );
            let realm = restore(&limited);
            assert!(matches!(
                run(realm.execute(&miss)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
            assert!(matches!(
                run(realm.execute(&hit)),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
    }
}
