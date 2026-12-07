//! Nested calls between buffer built-ins and guest code.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

/// An option getter and an atomic operand can call each other through
/// guest code. Resumption reads current bytes in the original realm.
#[test]
fn nested_getters_and_operands() {
    let source = "var bytes=Uint8Array.fromHex('0102');var order=''; \
                var operand={valueOf:function(){order+='v';return 3;}}; \
                var opts={get alphabet(){order+='a'; Atomics.add(bytes,0,operand); return 'base64';}, \
                get omitPadding(){order+='o'; return true;}}; \
                bytes.toBase64(opts)==='BAI' && order==='avo' && bytes[0]===4";
    for policy in [Policy::default(), Policy::permissive()] {
        let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&script)).unwrap(), Value::Boolean(true));
    }
}
