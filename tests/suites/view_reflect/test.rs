//! Reflective indexed property operations through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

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

/// Each immutable index is enumerable but read-only. Equivalent
/// definitions preserve its bits without converting the proposed value.
#[test]
fn immutable_descriptors() {
    cases(&[
        "var a=new Uint8Array(new Uint8Array([7]).buffer.transferToImmutable()); \
         var d=Reflect.getOwnPropertyDescriptor(a,0), bad={valueOf(){throw 4}}; \
         d.value===7 && !d.configurable && !d.writable && d.enumerable && \
         Reflect.defineProperty(a,0,{ value: 7, configurable: false, writable: false }) && \
         !Reflect.defineProperty(a,0,{ value: 263 }) && !Reflect.defineProperty(a,0,{ value: bad }) && \
         !Reflect.defineProperty(a,0,{ enumerable: false }) && !Reflect.defineProperty(a,0,{ writable: true }) && \
         !Reflect.defineProperty(a,0,{get(){return 7}}) && !Reflect.defineProperty(a,1,{}) && \
         Object.freeze(a)===a && Object.isFrozen(a) && Object.keys(a)[0]==='0'",
        "var raw=new Uint32Array([0x80000000,0x7fa00007]); \
         var a=new Float32Array(raw.buffer.sliceToImmutable()); \
         Reflect.defineProperty(a,0,{ value: -0 }) && !Reflect.defineProperty(a,0,{ value: 0 }) && \
         Reflect.defineProperty(a,1,{ value: NaN }) && new Uint32Array(a.buffer)[1]===0x7fa00007",
        "var b=new BigInt64Array([-1n]).buffer.transferToImmutable(); \
         var s=new BigInt64Array(b), u=new BigUint64Array(b), max=18446744073709551615n; \
         Reflect.defineProperty(s,0,{ value: -1n }) && !Reflect.defineProperty(s,0,{ value: max }) && \
         Reflect.defineProperty(u,0,{ value: max }) && !Reflect.defineProperty(u,0,{ value: -1n }) && \
         Reflect.getOwnPropertyDescriptor(u,0).value===max && !Reflect.deleteProperty(s,0)",
    ]);
}

/// Immutable Set rejects missing numeric indices before coercion
/// and before inspecting a distinct receiver. Named keys remain ordinary.
#[test]
fn immutable_indices() {
    cases(&[
        "var a=new Int8Array(new ArrayBuffer(1).transferToImmutable()), r=Proxy.revocable({},{}); \
         r.revoke();var value={valueOf(){throw 1}};var x=(a[0]=value); \
         x===value && a[0]===0 && !Reflect.set(a,0,value) && !Reflect.set(a,0,value,r.proxy) && \
         !Reflect.set(a,'-0',value,r.proxy) && !Reflect.set(a,3,value) && !Reflect.set(a,NaN,value) && \
         !Reflect.set(new Int8Array(1),0,0,a) && Reflect.set(a,'01',value) && a['01']===value",
        "var a=new Uint8Array(new ArrayBuffer(0).transferToImmutable()); \
         var o=Object.create(a), value={valueOf(){throw 1}}, n=0; \
         function set(obj,key){'use strict';try{obj[key]=value}catch(e){if(e instanceof TypeError)n++}} \
         set(a,0);set(a,'-0');set(o,'-0');set(o,1);set(o,NaN); \
         o[-1]=value; n===5 && !Object.hasOwn(o,'-1')",
        "var t=new Uint8Array(0),r={},v={valueOf(){throw 9}}; \
         Reflect.set(t,'NaN',v,r) && !('NaN' in r) && Reflect.set(t,0,v,r)",
    ]);
}

/// Bulk operations require writable storage even for an empty range.
/// Copying operations can read immutable data and produce mutable results.
#[test]
fn immutable_bulk_methods() {
    cases(&[
        "var b=new Uint16Array([8,6]).buffer.transferToImmutable(), a=new Uint16Array(b); \
         var v={valueOf(){throw 1}}, n=0;function bad(f){try{f()}catch(e){if(e instanceof TypeError)n++}} \
         bad(()=>a.set([],v));bad(()=>a.copyWithin(v,0));bad(()=>a.fill(v));bad(()=>a.reverse()); \
         bad(()=>a.sort(function(){throw 2})); bad(()=>a.subarray(2).reverse()); \
         var t=a.slice(), r=a.toReversed(), s=a.toSorted(), w=a.with(0,4); t[0]=11; \
         n===6 && a[0]===8 && a.subarray(1).buffer===b && t[0]===11 && r[0]===6 && s[1]===8 && w[0]===4",
        "var a=new Int8Array(0), r=new Uint8Array(new ArrayBuffer(0).transferToImmutable()), o={}; \
         o[Symbol.species]=function(){return r}; a.constructor=o; var n=0; \
         try{a.filter(()=>true)}catch(e){if(e instanceof TypeError)n++} \
         try{a.map(()=>4)}catch(e){if(e instanceof TypeError)n++} \
         try{a.slice()}catch(e){if(e instanceof TypeError)n++} \
         n===3 && a.subarray()===r",
        "var b=new Int8Array([2,5]).buffer.sliceToImmutable(), a=new Int8Array(b); \
         var r=a.map(v=>v+1),f=a.filter(v=>v>2),x=new Int16Array(2); x.set(a); \
         r[1]===6 && f[0]===5 && x[0]===2 && !r.buffer.immutable && !f.buffer.immutable",
    ]);
}

/// Custom constructors returning immutable storage must fail before
/// array-like reads, even when a static factory requests no items.
#[test]
fn immutable_static_result() {
    cases(&[
        "var r=new Uint8Array(new ArrayBuffer(1).transferToImmutable()), calls=''; \
         function C(n){calls+=n;return r} \
         try{Uint8Array.of.call(C)}catch(e){if(e instanceof TypeError)calls+='o'} \
         try{Uint8Array.from.call(C, { length: 1, get 0(){throw 4} })}catch(e){if(e instanceof TypeError)calls+='f'} \
         calls==='0o1f' && !Uint8Array.from(r).buffer.immutable",
    ]);
}

/// Proxy traps cannot report a different value or hide a
/// non-configurable integer index on immutable storage.
#[test]
fn immutable_trap_invariants() {
    cases(&[
        "var a=new Uint8Array(new Uint8Array([5]).buffer.transferToImmutable()); \
         var p=new Proxy(a,{has(){return false},get(){return 9},set(){return true}, \
             getOwnPropertyDescriptor(){return undefined},defineProperty(){return true}}), n=0; \
         function err(f){try{f()}catch(e){if(e instanceof TypeError)n++}} \
         err(()=>Reflect.has(p,0));err(()=>Reflect.get(p,0));err(()=>Reflect.set(p,0,10)); \
         err(()=>Reflect.getOwnPropertyDescriptor(p,0));err(()=>Reflect.defineProperty(p,0,{ value: 42 })); \
         n===5 && Reflect.set(p,0,5) && a[0]===5",
    ]);
}

/// Proxy fields are read in order on both paths. Only an element coerces
/// the value, after the last field, even if conversion calls two methods.
#[test]
fn intercepted_descriptor() {
    cases(&[r"
        var a = new BigInt64Array([7n]), log = '';
        var v = {
            valueOf() { log += ' valueOf'; return this },
            toString() { log += ' toString'; return '-5' }
        };
        var d = new Proxy({ value: v, writable: true }, {
            has(o, k) { log += ' ?' + k; return k in o },
            get(o, k, receiver) {
                if (receiver !== d) throw 1;
                log += ' ' + k;
                return o[k];
            }
        });
        var key = { toString() { log += 'key'; return '0' } };
        var fields = ' ?enumerable ?configurable ?value value ?writable writable ?get ?set';
        var element = Reflect.defineProperty(a, key, d) && a[0] === -5n &&
            log === 'key' + fields + ' valueOf toString';
        log = '';
        element && Object.defineProperty(a, '00', d) === a &&
            log === fields && a['00'] === v && a[0] === -5n
    "]);
}

/// Invalid accessors stop the read early. A mixed descriptor still reads
/// its final field, whose own exception takes precedence. No write occurs.
#[test]
fn invalid_element_descriptor() {
    cases(&[r"
        var a = new Uint8Array([6]), log = '', thrown = {};
        var key = { toString() { log += 'K'; return '0' } };
        var v = { valueOf() { throw 1 } };
        function rejected(d) {
            try { Reflect.defineProperty(a, key, d) }
            catch (e) {
                if (e === thrown) log += 'X';
                else if (e instanceof TypeError) log += 'T';
                else throw e;
            }
        }
        rejected(null);
        rejected({ value: v, get: 1, get set() { throw thrown } });
        rejected({ value: v, get: undefined, get set() { throw thrown } });
        rejected({ value: v, get: undefined, set: undefined });
        log === 'KTKTKXKT' && a[0] === 6
    "]);
}

/// The last descriptor trap can remove or recreate the addressed element.
/// Its live presence decides whether conversion runs.
#[test]
fn descriptor_trap_resizes_target() {
    cases(&[r"
        var b = new ArrayBuffer(1, { maxByteLength: 2 }), a = new Uint8Array(b);
        var size = 0, calls = 0;
        var d = new Proxy({ value: { valueOf() { calls++; return 259 } } }, {
            has(o, k) {
                if (k === 'set') b.resize(size);
                return k in o;
            }
        });
        var missing = !Reflect.defineProperty(a, 0, d) && calls === 0 && a.length === 0;
        size = 2;
        missing && Reflect.defineProperty(a, 1, d) && calls === 1 &&
            a.length === 2 && a[0] === 0 && a[1] === 3
    "]);
}

/// Even a flags-only query observes descriptor conversion once per key.
/// A transparent outer proxy cannot bypass the inner handler.
#[test]
fn enumerable_trap_fields() {
    cases(&[r"
        const a = new Uint8Array([1, 2]);
        const seen = [];
        const p = new Proxy(a, {
            getOwnPropertyDescriptor(t, k) {
                seen.push(k);
                return {
                    configurable: true,
                    enumerable: k === '0',
                    get value() { seen.push('value'); return -1; }
                };
            }
        });
        Object.keys(new Proxy(p, {})).join() === '0' &&
            seen.join() === '0,value,1,value'
    "]);
}

/// A transparent inner proxy forwards the need to compare fixed values,
/// including the difference between a signed `BigInt` and its unsigned bits.
#[test]
fn nested_immutable_trap_invariants() {
    cases(&[r"
        const a = new BigInt64Array(new BigInt64Array([-1n]).buffer.transferToImmutable());
        const inner = new Proxy(a, {});
        let value = -1n;
        const outer = new Proxy(inner, {
            get() { return value; },
            defineProperty() { return true; },
            getOwnPropertyDescriptor() { return {enumerable: true, value}; }
        });
        const match = outer[0] === -1n && Object.keys(outer).length === 1
            && Reflect.defineProperty(outer, '0', {writable: false});
        value = 18446744073709551615n;
        function rejected(f) { try { f(); } catch(e) { return e instanceof TypeError; } }
        match && rejected(() => outer[0]) && rejected(() => Object.keys(outer))
            && rejected(() => Reflect.defineProperty(outer, '0', {writable: true}))
    "]);
}
