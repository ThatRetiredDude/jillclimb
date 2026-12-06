//! Reflective indexed property operations through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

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

/// Only valid integer keys appear present. They cannot be deleted, and
/// their descriptors expose the current element as a writable value.
#[test]
fn own_element() {
    cases(&[
        "var a=new Uint8Array(2); a[0]=257; var d=Object.getOwnPropertyDescriptor(a,-0); d.value===1 && d.writable && d.configurable && d.enumerable && Object.hasOwn(a,0n) && a.hasOwnProperty(1) && a.propertyIsEnumerable(0) && !Reflect.deleteProperty(a,0)",
        "var a=new BigInt64Array(1); a[0]=-4n; Reflect.getOwnPropertyDescriptor(a,0).value===-4n && Object.getOwnPropertyDescriptor(new BigUint64Array(a.buffer),0).value===18446744073709551612n",
        "var a=new Uint8Array(0); Uint8Array.prototype[0]=99; !Reflect.has(a,0) && Reflect.get(a,0,{})===undefined && Reflect.deleteProperty(a,0) && Reflect.getOwnPropertyDescriptor(a,0)===undefined && !Object.hasOwn(a,'-0')",
        "var a=new Uint8Array(1); a['01']=3; a[9007199254740993n]=7; var k=Symbol();a[k]=4; Reflect.get(a,'01')===3 && Reflect.get(a,9007199254740993n)===7 && Reflect.has(a,k) && a.propertyIsEnumerable(k) && Reflect.deleteProperty(a,k) && !Object.hasOwn(a,k)",
    ]);
}

/// An invalid index discards a write through another receiver. Present
/// elements check the receiver's own descriptor before any coercion.
#[test]
fn distinct_receiver() {
    cases(&[
        "var a=new Uint8Array(1), b={}; var v={valueOf:function(){throw 1;}}; Reflect.set(a,0,v,b) && b[0]===v && a[0]===0 && Reflect.set(a,7,v,b) && !Object.hasOwn(b,7)",
        "var a=new Uint8Array(1), b=[]; a[0]=5; Reflect.get(a,0,undefined)===5 && !Reflect.set(a,0,9,undefined) && Reflect.set(a,0,9,b) && b.length===1 && b[0]===9 && a[0]===5",
        "var a=new Uint8Array(1), b={}; Object.defineProperty(b,'0',{set:function(){throw 8;}}); !Reflect.set(a,0,9,b) && !Reflect.set(a,0,9,Object.preventExtensions({}))",
        "var a=new Uint8Array(1), b=new BigInt64Array(1); Reflect.set(a,0,'-1',b) && b[0]===-1n && !Reflect.set(a,0,1,new BigInt64Array(0)) && a[0]===0",
        "var a=new Int8Array(0), n=0; var value={ valueOf:function(){n++;return 3;}}; Reflect.set(a,0,value) && Reflect.set(a,0,value,a) && Reflect.set(a,0,value,undefined) && n===2",
    ]);
}

/// Rejected attributes and invalid indices suppress value coercion. Descriptor
/// getters themselves always run, and may change the set of valid indices.
#[test]
fn define_element() {
    cases(&[
        "var a=new Uint8Array(1); var v={valueOf:function(){throw 9;}}; !Reflect.defineProperty(a,0,{value:v,writable:false}) && !Reflect.defineProperty(a,0,{enumerable:false}) && !Reflect.defineProperty(a,0,{configurable:false}) && !Reflect.defineProperty(a,0,{get:undefined}) && !Reflect.defineProperty(a,2,{value:v}) && Reflect.defineProperty(a,0,{})",
        "var b=new ArrayBuffer(0,{ maxByteLength: 2 });var a=new Uint8Array(b);var k={toString:function(){b.resize(1);return '1';}}; var d={get value(){b.resize(2);return {valueOf:function(){return 259;}};}}; Object.defineProperty(a,k,d)===a && a[1]===3",
        "var b=new ArrayBuffer(2,{ maxByteLength: 2 });var a=new Uint8Array(b);var ok=Reflect.defineProperty(a,1,{value:{valueOf:function(){b.resize(0);return 7;}}}); b.resize(2); ok && a[1]===0",
        "var a=new Uint8Array(1), n=0;try{Object.defineProperty(a,1,{get value(){n++;return 7;}});}catch(e){if(e instanceof TypeError)n++;} n===2",
    ]);
}

/// A non-numeric key observes one conversion and preserves getter receivers.
#[test]
fn ordinary_fallback() {
    cases(&[
        "var a=new Uint8Array(1), n=0;var key={toString:function(){n++;return '00';}}; Object.defineProperty(a,key,{get:function(){return this.x;}}); Reflect.get(a,key,{ x: 9 })===9 && Object.hasOwn(a,key) && !a.propertyIsEnumerable(key) && n===4",
        "var a=new Uint8Array(1), n=0;var k={toString:function(){throw 33;}};try{Reflect.has(a,k);}catch(e){n=e;} n===33",
    ]);
}

/// Guest recursion through descriptor getters must not grow the native stack.
#[test]
fn nested_descriptors() {
    std::thread::Builder::new().stack_size(128*1024).spawn(|| {
        cases(&["var a=new Int8Array(1), n=240; var d={get value(){ if(n){n--;Reflect.defineProperty(a,0,d);} return 17;}}; Object.defineProperty(a,0,d)===a && n===0 && a[0]===17"]);
    }).unwrap().join().unwrap();
}

/// A view can stop accepting new properties only when integer indices
/// cannot appear or reappear through growth of its backing buffer.
#[test]
fn prevent_extensions() {
    cases(&[
        "var a=new Uint8Array(1); Object.preventExtensions(a)===a && !Object.isExtensible(a) && Reflect.preventExtensions(a) && Reflect.set(a,0,9) && a[0]===9 && !Reflect.set(a,'name',7)",
        "var b=new ArrayBuffer(1,{ maxByteLength: 2 }); var fixed=new Uint8Array(b,0,1), tracking=new Uint8Array(b);var threw=false;try{Object.preventExtensions(fixed);}catch(e){threw=e instanceof TypeError;} threw && !Reflect.preventExtensions(tracking) && Reflect.isExtensible(fixed) && Reflect.isExtensible(tracking)",
        "var b=new SharedArrayBuffer(1,{ maxByteLength: 3 }); var fixed=new Uint8Array(b,0,1), tracking=new Uint8Array(b); var ok=Reflect.preventExtensions(fixed); b.grow(2);ok && !Reflect.isExtensible(fixed) && !Reflect.preventExtensions(tracking) && fixed.length===1 && tracking.length===2",
        "var a=new Uint8Array(2);a.buffer.transfer(); Reflect.preventExtensions(a) && !Object.hasOwn(a,0) && !Reflect.set(a,'extra',1)",
        "var a=new Uint8Array(0); var v={toString:function(){throw 1;}}; Reflect.preventExtensions(a,v) && Object.preventExtensions(a,v)===a",
    ]);
}

/// Indexed names precede ordinary names, including hidden properties.
/// Symbols come last. Reading the key list must not invoke accessors.
#[test]
fn ordered_keys() {
    cases(&[
        "var a=new Int8Array(12),s=Symbol('x');a[s]=0; a['01']=3; Object.defineProperty(a,'hidden',{get:function(){throw 5;}});a[-1]=9; var k=Reflect.ownKeys(a); k.length===15 && k[0]==='0' && k[11]==='11' && k[12]==='01' && k[13]==='hidden' && k[14]===s",
        "var b=new ArrayBuffer(1,{ maxByteLength: 4 }), a=new Uint8Array(b); a.x=5; var k=Reflect.ownKeys(a); b.resize(3); var m=Reflect.ownKeys(a); b.transfer(); var n=Reflect.ownKeys(a); k.length===2 && k[1]==='x' && m.length===4 && m[2]==='2' && n.length===1 && n[0]==='x'",
        "var b=new ArrayBuffer(4,{ maxByteLength: 4 }), a=new Int16Array(b,0,2);b.resize(2); var x=Reflect.ownKeys(a);b.resize(4);var y=Reflect.ownKeys(a);x.length===0 && y.length===2 && y[1]==='1'",
    ]);
}

/// Classification of numeric strings and `BigInt` property keys agrees with
/// Number spelling at the precision and exponential-notation boundaries.
#[test]
fn numeric_spelling_boundaries() {
    cases(&[
        "var a=new Uint8Array(1); Reflect.defineProperty(a,9007199254740993n,{ value: 7 }) && !Reflect.defineProperty(a,9007199254740992n,{ value: 7 }) && Reflect.get(a,'9007199254740993')===7 && !Reflect.has(a,9007199254740992n)",
        "var a=new Uint8Array(1); Reflect.set(a,1000000000000000000000n,9) && Reflect.get(a,'1000000000000000000000')===9 && !Reflect.has(a,'1e+21') && !Reflect.defineProperty(a,'-0',{ value: 5 }) && Reflect.defineProperty(a,-0,{ value: 5 }) && a[0]===5",
    ]);
}

/// An alias can invalidate an accepted write during coercion. A missing
/// index on a distinct receiver must not invoke value conversion at all.
#[test]
fn aliased_receivers() {
    cases(&[
        "var b=new ArrayBuffer(2,{ maxByteLength: 4 }), a=new Uint8Array(b), t=new Int16Array(b), count=0; var v={valueOf:function(){count++;b.resize(1);return 9;}}; var ok=Reflect.set(a,'0',v,t); b.resize(2);ok && a[0]===0 && count===1 && !Reflect.set(a,1,v,t) && count===1",
        "var a=new Uint8Array(1), log=''; var key={toString:function(){log+='K';a.buffer.transfer();return '0';}};var d={get value(){log+='D';return {valueOf:function(){log+='V';return 1;}};}}; !Reflect.defineProperty(a,key,d) && log==='KD'",
    ]);
}

/// Protected Object enumeration reads live values without invoking a
/// getter when only descriptors or names are requested.
#[test]
fn object_enumeration() {
    cases(&[
        "var a=new BigInt64Array([1n,-7n]), k=Symbol(); a[k]=3; var calls=0; \
         Object.defineProperty(a,'x',{get:function(){calls++;return 9;}, enumerable:true}); \
         Reflect.ownKeys=Reflect.getOwnPropertyDescriptor=function(){throw 8;}; \
         var d=Object.getOwnPropertyDescriptors(a), names=Object.keys(a), values=Object.values(a); \
         d[1].value===-7n && d[k].value===3 && names.length===3 && names[0]==='0' && \
         names[2]==='x' && values[1]===-7n && values[2]===9 && calls===1",
        "var a=new Uint8Array(2); var k=Symbol(); \
         Object.defineProperty(a,'hidden',{value:'value'});a[k]=8; \
         var s=Object.getOwnPropertySymbols(a), names=Object.getOwnPropertyNames(a); \
         names.length===3 && names[2]==='hidden' && s.length===1 && s[0]===k",
    ]);
}

/// An active element rejects integrity changes after extension prevention.
/// A detached fixed view can then seal and freeze its ordinary properties.
#[test]
fn integrity_levels() {
    cases(&[
        "var a=new Int8Array(1);a.x=3;var n=0; \
         try{ Object.freeze(a); }catch(e){ if(e instanceof TypeError)n++; } \
         if (!Object.isExtensible(a) && !Object.isFrozen(a) && !Object.isSealed(a)) n++; \
         a.buffer.transfer(); \
         n===2 && Object.seal(a)===a && Object.isSealed(a) && !Object.isFrozen(a) && \
         Object.freeze(a)===a && Object.isFrozen(a) && !Reflect.set(a,'x',2) && a.x===3",
        "var a=new Uint8Array(new ArrayBuffer(0,{ maxByteLength: 1 })); var err; \
         try{Object.seal(a);}catch(e){err=e;} \
         err instanceof TypeError && Object.isExtensible(a) && !Object.isSealed(a)",
    ]);
}

/// A distinct exotic receiver is inspected and defined using its own
/// descriptor. Neither its set trap nor numeric conversion runs here.
#[test]
fn intercepted_receiver() {
    cases(&[
        "var t=new Int8Array(11), v={valueOf(){throw 1}}, dest={}, log=''; \
         var r=new Proxy(dest,{set(){throw 2}, \
             getOwnPropertyDescriptor(obj,k){log+='G'+k;return Reflect.getOwnPropertyDescriptor(obj,k)}, \
             defineProperty(obj,k,d){log+='D'+k;if(!d.enumerable||!d.configurable||!d.writable)throw 3; \
               return Reflect.defineProperty(obj,k,d)}}); \
         Reflect.set(t,10,v,r) && log==='G10D10' && dest[10]===v && t[10]===0",
        "var t=new Uint8Array(1),v={valueOf(){throw 7}}; \
         var r=Proxy.revocable({},{});r.revoke(); \
         Reflect.set(t,'-0',v,r.proxy) && Reflect.set(t,1,v,r.proxy) && \
         (function(){try{Reflect.set(t,0,v,r.proxy);return false}catch(e){return e instanceof TypeError}})()",
        "var t=new Uint8Array([7]), v={valueOf(){throw 1}}, log=''; \
         var r=new Proxy({},{getOwnPropertyDescriptor(){log+='g'; \
             return {configurable:true,set:function(){throw 2}}},defineProperty(){throw 3}}); \
         !Reflect.set(t,0,v,r) && log==='g' && t[0]===7",
    ]);
}

/// A transparent receiver on the source buffer defines a typed element
/// through protected intrinsics, despite changes to public Reflect methods.
#[test]
fn trapped_alias() {
    cases(&[
        "var a=new Uint8Array([3]), count=0; \
          var r=new Proxy(a,{}); var v={valueOf(){count++;return 258}}; \
          Reflect.getOwnPropertyDescriptor=Reflect.defineProperty=function(){throw 8}; \
          Reflect.set(a,0,v,r) && count===1 && a[0]===2",
        "var b=new ArrayBuffer(1,{ maxByteLength: 2 }), a=new Uint8Array(b), obj={}; \
          var r=new Proxy(obj,{getOwnPropertyDescriptor(){b.resize(0);return undefined}}); \
          Reflect.set(a,0,9,r) && obj[0]===9 && a[0]===undefined",
    ]);
}
