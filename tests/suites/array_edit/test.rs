//! Observable edits and intrinsic copies through the public API.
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
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Copying reads through holes in the specified order. With skips
/// the replacement index. Neither operation consults the constructor.
#[test]
fn copies() {
    for source in [
        "let a=[1,,3]; Object.defineProperty(a,'constructor',{get(){throw 0}});
         let b=a.toReversed();let c=a.with(-1,5);
         b!==a && b[0]===3 && 1 in b && b[2]===1 && !(1 in a) &&
         c[0]===1 && 1 in c && c[1]===undefined && c[2]===5 && a[2]===3",
        "let log=0;let o={get length(){log=1;return 3},get 1(){throw 9},
         get 0(){log=log*10+3;return 3},get 2(){log=log*10+4;return 4}};
         let i={valueOf(){log=log*10+2;return -2}};
         let r=Array.prototype.with.call(o,i,8);
         log===1234 && r.length===3 && r[0]===3 && r[1]===8 && r[2]===4",
        "let n=0,o={ length: 2, get 0(){return ++n},get 1(){return ++n}};
         let a=Array.prototype.toReversed.call(o);
         a[0]===1 && a[1]===2 && n===2",
        "let a=Array.prototype.toReversed.call('ab');
         let b=Array.prototype.with.call('abc',1,true);
         a[0]==='b' && a[1]==='a' && b[0]==='a' && b[1]===true && b[2]==='c'",
        "let n=0;try{[].with(0,7)}catch(e){if(e instanceof RangeError)n++}
         try{[1].with(Infinity,7)}catch(e){if(e instanceof RangeError)n++}
         try{Array.prototype.toReversed.call({length:4294967296,get 0(){throw 9}})}
         catch(e){if(e instanceof RangeError)n++}
         n===3 && [1].with()[0]===undefined && [].toReversed().length===0",
    ] {
        check(source);
    }
}

/// Mutations retain holes, respect overlapping ranges and stop at the
/// first refused write, preserving effects of earlier successful writes.
#[test]
fn mutations() {
    for source in [
        "let a=[1,2,,4];a.copyWithin(1,0)===a &&
         a[0]===1 && a[1]===1 && a[2]===2 && !(3 in a) &&
         a.copyWithin(0,-2)===a && a[0]===2 && !(1 in a)",
        "let a=[1,,,4,5]; let item={};
         a.fill(item,-4,-1)===a && a[1]===item && a[3]===item && a[4]===5 &&
         a.reverse()===a && a[0]===5 && a[4]===1 && a[2]===item",
        "let a=[,2,,4];a.reverse();
         a[0]===4 && !(1 in a) && a[2]===2 && !(3 in a)",
        "let n=0, a=[1,2,3]; Object.defineProperty(a,'1',{ writable: false });
         try{a.fill(0)}catch(e){if(e instanceof TypeError)n++}
         try{Array.prototype.reverse.call('ab')}catch(e){if(e instanceof TypeError)n++}
         n===2 && a[0]===0 && a[1]===2 && a[2]===3",
        "let o={ length: 0 }, n=0;
         function arg(i){return {valueOf(){n=10*n+i;return i}}}
         Array.prototype.copyWithin.call(o,arg(1),arg(2),arg(3));
         Array.prototype.fill.call(o,arg(9),arg(4),arg(5));
         n===12345",
    ] {
        check(source);
    }
}

/// Proxy effects expose the order and direction of each sparse read,
/// deletion and write. Dense copies never test for presence.
#[test]
fn trapped_indices() {
    let setup = "let trace='', t={0:'a',length:2};
        let o=new Proxy(t,{
            has(t,k){trace+='h'+k;return k in t},
            get(t,k,r){if(r!==o)throw 1;trace+='g'+k;return t[k]},
            set(t,k,v,r){if(r!==o)throw 2;trace+='s'+k;t[k]=v;return true},
            deleteProperty(t,k){trace+='d'+k;return delete t[k]}
        });";
    for operation in [
        "let r=Array.prototype.reverse.call(o);
         r===o && trace==='glengthh0g0h1d0s1' && !(0 in t) && t[1]==='a'",
        "let r=Array.prototype.copyWithin.call(o,0,1);
         r===o && trace==='glengthh1d0' && !(0 in t)",
        "t.length=3; let r=Array.prototype.copyWithin.call(o,1,0);
         r===o && trace==='glengthh1d2h0g0s1' && t[1]==='a'",
        "let r=Array.prototype.fill.call(o,4);
         r===o && trace==='glengths0s1' && t[0]===4 && t[1]===4",
        "let r=Array.prototype.toReversed.call(o);
         trace==='glengthg1g0' && 0 in r && r[0]===undefined && r[1]==='a'",
        "let r=Array.prototype.with.call(o,0,9);
         trace==='glengthg1' && r[0]===9 && 1 in r && r[1]===undefined",
    ] {
        check(&format!("{setup}{operation}"));
    }
}

/// Earlier setters and delete traps can reject or throw. No later
/// action may run after either failure.
#[test]
fn abrupt_traps() {
    for source in [
        "let n=0,p=new Proxy([1,2],{set(){n++;return false}});
         try{Array.prototype.reverse.call(p);false}catch(e){n===1 && e instanceof TypeError}",
        "let n=0,p=new Proxy([1,,],{deleteProperty(){throw 9},set(){n++;return true}});
         try{Array.prototype.reverse.call(p);false}catch(e){n===0 && e===9}",
        "let n=0,p=new Proxy([1,2],{has(){throw 3},set(){n++;return true}});
         try{Array.prototype.copyWithin.call(p,1,0);false}catch(e){n===0 && e===3}",
    ] {
        check(source);
    }
}

/// Nested calls preserve their own register windows and continuations.
/// Frame exhaustion during either operation escapes guest handlers.
#[test]
fn nested_edits() {
    use jillclimb_interpreter::{ExecutionError, Fault, Limit, Resource};
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for source in [
                "var n=96,a=[1];
            var o=new Proxy(a,{set(t,k,v){
                if(--n>0)Array.prototype.fill.call(o,v);
                t[k]=v;return true
            }});
            try{Array.prototype.fill.call(o,7); n===0&&a[0]===7} catch(e){false}",
                "var n=96, a={length: 2, get 1(){
                    let k=--n;
                    if(k===0)return 1;
                    let child=Array.prototype.with.call(a,0,k);
                    if(child[0]!==k)throw k;
                    return child[1]+1
                }};
                try {let r=Array.prototype.with.call(a,0,96);
                  r[0]===96 && r[1]===96 && n===0} catch(e){false}",
            ] {
                let program = run(compile(
                    &Local,
                    source,
                    CompileOptions::default(),
                    &Policy::default(),
                ))
                .unwrap();
                let mut policy = Policy::permissive();
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(20));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Dense copies call the getter even when a Has trap would report
/// absence. An exception from that getter must leave the operation.
#[test]
fn dense_getter_throws_on_apparent_hole() {
    check(
        "let t={}, n=0, h=0;
        let p=new Proxy({ length: 2 },{
          has(){h++;return false},
          get(o,k){if(k==='1')throw t;return o[k]}
        });
        try{Array.prototype.toReversed.call(p)}catch(e){if(e===t)n++}
        try{Array.prototype.with.call(p,0,8)}catch(e){if(e===t)n++}
        n===2 && h===0",
    );
}

/// Primitive string failures follow the argument conversions. No-op
/// mutations on primitive strings return real String objects.
#[test]
fn immutable_bounds() {
    check(
        "let n=0;
        function mark(k){return {valueOf(){n=10*n+k;return k-1}}}
        try{Array.prototype.copyWithin.call('abc',mark(1),mark(2),mark(3))}
        catch(e){if(e instanceof TypeError)n=10*n+4}
        let a=Array.prototype.reverse.call('a');
        let b=Array.prototype.copyWithin.call('b',1,0);
        let c=Array.prototype.fill.call('c',7,1);
        n===1234 && typeof a==='object' && a[0]==='a' &&
        typeof b==='object' && b[0]==='b' &&
        typeof c==='object' && c[0]==='c'",
    );
}
