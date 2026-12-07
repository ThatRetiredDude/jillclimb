//! Data view coercions through public execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let p = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Offset conversion precedes type-specific value conversion. Endianness
/// uses truthiness, without invoking user code. Writes use current bounds.
#[test]
fn numeric_order() {
    check(
        "var b = new ArrayBuffer(1,{maxByteLength: 3}), d = new DataView(b), order=''; \
         var i = {valueOf: function(){order+='i';return 1;}}; \
         var v = {valueOf: function(){order+='v';b.resize(3);d.setInt8(0,-1);return 0x1234;}}; \
         var endian = {valueOf: function(){throw 9;}}; \
         d.setUint16(i,v,endian); \
         d.getInt8(0)===-1 && d.getUint16(i)===0x3412 && order==='ivi'",
    );
    check(
        "var d=new DataView(new ArrayBuffer(9)); \
         d.setBigInt64({valueOf:()=>1},{valueOf:()=>'-18446744073709551617'},true); \
         d.getBigInt64(1,true)===-1n && d.getBigUint64(1)===18446744073709551615n",
    );
}

/// Bad receivers and failed indices reject before the value is touched.
/// Bounds errors wait until both conversions, even after detachment.
#[test]
fn abrupt_access() {
    check(
        "var d=new DataView(new ArrayBuffer(8)), n=0, bad={valueOf:function(){throw 3;}}; \
         try{d.setInt8.call({},bad,bad);}catch(e){if(e instanceof TypeError)n++;} \
         try{d.setInt8(-1,bad);}catch(e){if(e instanceof RangeError)n++;} \
         try{d.setInt8(8,bad);}catch(e){if(e===3)n++;} \
         try{d.setBigInt64({valueOf:function(){d.buffer.transfer();return 0;}},'x');} \
         catch(e){if(e instanceof SyntaxError)n++;} \
         try{d.getInt32(bad);}catch(e){if(e===3)n++;} \
         n===5 && d.byteLength===0 && d.byteOffset===0",
    );
}

/// Shrinking can invalidate the whole view or only the selected span.
/// Both rejected writes leave the remaining bytes untouched.
#[test]
fn shrunk_view() {
    check(
        "var b=new ArrayBuffer(5,{ maxByteLength: 8 }), fixed=new DataView(b,1,4), t=new DataView(b,1); \
         var n=0, v={valueOf:function(){b.resize(3);return 123;}}; t.setUint8(0,5); \
         try{fixed.setUint16(0,v);}catch(e){if(e instanceof TypeError)n++;} \
         try{t.setUint16(1,v);}catch(e){if(e instanceof RangeError)n++;} \
         n===2 && t.getUint8(0)===5 && t.getUint8(1)===0 && fixed.byteOffset===0",
    );
}

/// Length is bounded by the size sampled after offset conversion. The
/// constructor checks for later detachment and resize before publication.
#[test]
fn constructor_effects() {
    check(
        "var b = new ArrayBuffer(2,{ maxByteLength: 8 }), n=0; \
         try{new DataView(b, 1, {valueOf:function(){b.resize(4);return 2;}});} \
         catch(e){if(e instanceof RangeError)n++;} \
         var a=new DataView(b,{valueOf:function(){b.resize(8);return 7;}},1); \
         try{new DataView(b,0,{valueOf:function(){b.transfer();return 1;}});} \
         catch(e){if(e instanceof TypeError)n++;} \
         try{new DataView(b,{valueOf:function(){return -1;}});} \
         catch(e){if(e instanceof RangeError)n++;} n===3 && a.buffer===b",
    );
}

/// The new target's getter runs after length conversion and can still
/// invalidate the proposed view before any new identity is published.
#[test]
fn prototype_effects() {
    check(
        "var b=new ArrayBuffer(4,{ maxByteLength: 8 }), order=''; var f=DataView.bind(null); \
         var offset={valueOf:function(){order+='o';return 2;}}; \
         var length={valueOf:function(){order+='l';return 2;}}; \
         Object.defineProperty(f,'prototype',{get:function(){order+='p';b.resize(3);return null;}}); \
         try{Reflect.construct(DataView,[b,offset,length],f);false} \
         catch(e){e instanceof RangeError && order==='olp'}",
    );
}

/// Nested value conversions reuse the guest stack and resume the
/// original access independently of inner writes to the same buffer.
#[test]
fn nested_conversions() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "var d = new DataView(new ArrayBuffer(4)); \
               function f(n) { d.setUint32(0,{valueOf:function(){return n ? f(n-1)+1 : 0;}}); \
                 return d.getUint32(0); } f(40)===40",
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A prototype trap runs after size conversion. Its mutations affect
/// bounds, and revocation blocks fallback to the intrinsic prototype.
#[test]
fn intercepted_prototype() {
    check(
        "var b=new ArrayBuffer(6,{maxByteLength: 8}), log=''; \
         var n={valueOf:function(){log+='n';return 4;}}; \
         var t=new Proxy(DataView.bind(null),{get:function(o,k,r){ \
         if(k==='prototype'&&r===t)log+='p';b.resize(2);return DataView.prototype;}}); \
         try{Reflect.construct(DataView,[b,1,n],t);}catch(e){if(e instanceof RangeError)log+='r';} log==='npr'",
    );
    check(
        "var b=new ArrayBuffer(1), log=''; \
         var r=Proxy.revocable(DataView.bind(null),{get:function(){r.revoke();return null;}}); \
         try{Reflect.construct(DataView,[b],r.proxy);}catch(e){if(e instanceof TypeError)log+='r';} \
         var h=Proxy.revocable(DataView.bind(null),{get:function(){h.revoke();return DataView.prototype;}}); \
         log==='r' && Reflect.construct(DataView,[b],h.proxy).buffer===b",
    );
}

/// A fixed view invalidated during value conversion raises `TypeError` even
/// when the requested element was already past the end of the view.
#[test]
fn invalid_view_precedes_invalid_span() {
    check(
        "const b = new ArrayBuffer(2, {maxByteLength: 2}), d = new DataView(b, 0, 2);
         d.setFloat16(0, 1);
         let n = 0;
         if (d.getFloat16(0) === 1) n++;
         try { d.setFloat16(1, {valueOf() { b.resize(0); return 0 }}) }
         catch (e) { if (e instanceof TypeError) n++ }
         try { d.getFloat16(1) } catch (e) { if (e instanceof TypeError) n++ }
         b.resize(2);
         try { d.getFloat16(1) } catch (e) { if (e instanceof RangeError) n++ }
         n === 4",
    );
}
