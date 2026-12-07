#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} {e:?}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Borrowed static methods still create the intrinsic view. A subarray
/// setter leaves adjacent bytes intact and reports consumed whitespace.
#[test]
fn codec_aliases() {
    check(
        "var decode = Uint8Array.fromHex, a = decode('ff0000ff'); \
         var b = a.subarray(1, 3); \
         var p = b.setFromBase64(' -_8= ', {alphabet:'base64url'}); \
         p.read === 6 && p.written === 2 && a.toHex() === 'fffbffff' && \
         b.toBase64({omitPadding:true}) === '+/8'",
    );
}

/// A malformed suffix produces a catchable `SyntaxError` after the
/// successful prefix has been published through every shared view.
#[test]
fn malformed_suffix() {
    check(
        "var a = Uint8Array.fromBase64('AAAAAA=='); var n = 0; \
         try { a.setFromHex('12xx'); } catch(e) { if (e instanceof SyntaxError) n++; } \
         var first = a.at(0); \
         try { a.setFromBase64('AQID?'); } catch(e) { if (e instanceof SyntaxError) n++; } \
         n === 2 && first === 18 && a.toHex() === '01020300'",
    );
}

/// Hex parity counts UTF-16 code units, including an unexamined suffix.
/// An odd input rejects before any mutation. An invalid pair preserves
/// earlier bytes when decoding reaches it.
#[test]
fn hex_code_unit_length() {
    check(
        "var a = new Uint8Array(1), b = new Uint8Array(2), n = 0; \
         try { a.setFromHex('11\\u0141'); } catch(e) { if (e instanceof SyntaxError) n++; } \
         var before = a[0], p = a.setFromHex('11\\u0141x'); \
         try { b.setFromHex('11\\u0141x'); } catch(e) { if (e instanceof SyntaxError) n++; } \
         n === 2 && before === 0 && p.read === 2 && p.written === 1 && \
         a.toHex() === '11' && b.toHex() === '1100'",
    );
}

/// A full chunk ends consumption immediately. A valid digit that
/// makes the next chunk too large also shields the rest of the input.
#[test]
fn base64_capacity() {
    check(
        "var a = new Uint8Array(3), b = new Uint8Array(1); \
         var p = a.setFromBase64('AQID?'), q = a.setFromBase64('AQID '); \
         var r = b.setFromBase64('AQI?'); \
         p.read === 4 && p.written === 3 && q.read === 4 && q.written === 3 && \
         r.read === 0 && r.written === 0 && a.toHex() === '010203' && b[0] === 0",
    );
}

/// Both option getters run before bounds checking. They can grow a
/// length-tracking destination or detach the source before encoding.
#[test]
fn option_effects() {
    check(
        "var b = new ArrayBuffer(1, { maxByteLength: 2 }); var t = new Uint8Array(b); \
         var trace = 0; \
         var p = t.setFromBase64('-_8=', { \
            get alphabet() { trace = trace * 10 + 1; b.resize(2); return 'base64url'; }, \
            get lastChunkHandling() { trace = trace * 10 + 2; return 'strict'; } \
         }); \
         var bytes = t.toHex(); var caught = false; \
         try { t.toBase64({ get omitPadding() { b.transfer(); return true; } }); } \
         catch(e) { caught = e instanceof TypeError; } \
         trace === 12 && p.written === 2 && bytes === 'fbff' && caught",
    );
}

/// Nested option getters consume guest frames without native recursion.
#[test]
fn nested_options() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "function nested(n) { \
           if (n === 0) return 'base64'; \
           var a = Uint8Array.fromBase64('AA==', { get alphabet() { return nested(n - 1); } }); \
           return a.at(0) === 0 ? 'base64' : 'invalid'; \
         } \
         nested(32) === 'base64'",
            )
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Proxy-backed options use the original receiver and read each property
/// once. Inherited traps can resize the destination before decoding.
#[test]
fn intercepted_options() {
    check(
        "var b=new ArrayBuffer(1,{maxByteLength: 3}),a=new Uint8Array(b),log=''; \
         var p=new Proxy({}, {get:function(t,k,r){if(r!==opt)throw 1;log+=k; \
         if(k==='alphabet')return 'base64url';b.resize(3);return 'strict';}}); \
         var opt=Object.create(p); var result=a.setFromBase64('-_8=',opt); \
         log==='alphabetlastChunkHandling' && result.written===2 && a.toHex()==='fbff00'",
    );
    check(
        "var log='',a=Uint8Array.fromHex('ff'),p=new Proxy({}, {get:function(t,k,r){ \
         if(r!==p)throw 1;log+=k;if(k==='alphabet')return 'base64url';return true;}}); \
         a.toBase64(p)==='_w' && log==='alphabetomitPadding' && a.toHex(p)==='ff' && log==='alphabetomitPadding'",
    );
}

/// A bad alphabet suppresses the second read. A revoked proxy and a
/// getter that lies about a frozen property both throw before any write.
#[test]
fn rejected_traps() {
    check(
        "var n=0,a=Uint8Array.fromHex('ab'); \
         var p=new Proxy({}, {get:function(t,k,r){if(k==='alphabet')return 'other';throw 1;}}); \
         try{a.setFromBase64('AA==',p);}catch(e){if(e instanceof TypeError)n++;} \
         var h=Proxy.revocable({}, {get:function(){h.revoke();return 'base64';}}); \
         try{a.setFromBase64('AA==',h.proxy);}catch(e){if(e instanceof TypeError)n++;} \
         var target={}; Object.defineProperty(target,'alphabet',{value:'base64'}); \
         var bad=new Proxy(target,{get:function(){return 'base64url';}}); \
         try{a.setFromBase64('AA==',bad);}catch(e){if(e instanceof TypeError)n++;} \
         n===3 && a.toHex()==='ab'",
    );
}
