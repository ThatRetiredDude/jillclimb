//! Math.sumPrecise through the public compiler and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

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
        let value = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// No intermediate rounding or overflow may discard a term. Empty
/// sums and negative zeros retain their sign.
#[test]
fn exact_arrays() {
    check(
        "let s=Math.sumPrecise, big=1e308;
         s([-1])===-1 && s([big, 1, -big])===1
          && s([big, big, -big, -big, 5e-324])===5e-324
          && 1/s([])===-Infinity && 1/s([-0,-0])===-Infinity
          && 1/s([1,-1,-0])===Infinity && s([big,big])===Infinity",
    );
}

/// A non-Number after NaN closes the iterator without calling `valueOf`.
/// An exception from return cannot replace the original `TypeError`.
#[test]
fn invalid_value_closes_once() {
    check(
        "let count=0, closed=0, bad={valueOf:function(){throw 7}};
         let iter={
           next:function(){return { value: ++count===1 ? NaN : bad }},
           return:function(){closed+=this===iter ? 1 : 10; throw 9}
         };
         iter[Symbol.iterator]=function(){return this};
         try { Math.sumPrecise(iter); false }
         catch(e) { count===2 && closed===1 && e instanceof TypeError }",
    );
}

/// Abrupt step completion propagates by identity, even after infinity.
/// `IteratorClose` only applies to errors consuming an obtained value.
#[test]
fn failed_step_does_not_close() {
    check(
        "let count=0, mark={}, closed=false;
         let iter={
           next:function(){return {get value(){if (++count===2) throw mark; return Infinity}}},
           get return(){ closed=true; throw 7 }
         };
         iter[Symbol.iterator]=function(){return this};
         try { Math.sumPrecise(iter); false }
         catch(e) { e===mark && count===2 && !closed }",
    );
}

/// Nested sums retain separate native register windows on a small
/// stack. Guest handlers cannot intercept frame exhaustion.
#[test]
fn nested_sums() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = String::from(
                "function sum(n){
                   let i=0, iter={next:function(){
                     if (++i===1) return { value: 1e100 };
                     if (i===2) return { value: n===0 ? 1 : sum(n-1)+1 };
                     if (i===3) return { value: -1e100 };
                     return { done: true }
                   }};
                   iter[Symbol.iterator]=function(){return this};
                   return Math.sumPrecise(iter)
                 }
                 try { sum(100) } catch(e) { 0 }",
            );
            let policy = Policy::permissive();
            let program =
                run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
            drop(source);
            let mut limited = policy.clone();
            limited.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(101.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Sorting, a precise sum and its iterator getter use three separate
/// windows, including on error and subsequent retry.
#[test]
fn compare_by_sum() {
    check(
        r#"
            let throws = true;
            const marker = {};
            function cmp(x, y) {
                const iter = {i: 0, next: function() {
                    if (++this.i === 1) return {value: 1e308};
                    if (this.i === 2) return {get value() {
                        return [6, 3].sort(function(a, b) {
                            if (throws) throw marker;
                            return a - b;
                        })[0] * (x-y);
                    }};
                    if (this.i === 3) return {value: -1e308};
                    return {done: true};
                }};
                iter[Symbol.iterator] = function() {return this;};
                return Math.sumPrecise(iter);
            }
            const ary = [3, 1, 2];
            try { ary.sort(cmp); throw -1; }
            catch(e) {if (e !== marker || ary[0] !== 3) throw -2;}
            throws = false;
            ary.sort(cmp);
            ary[0] === 1 && ary[1] === 2 && ary[2] === 3;
        "#,
    );
}

/// At -2^53 the neighbor toward zero is one unit away, the other two.
/// Round the exact sum once, including a subnormal term beyond a tie.
#[test]
fn negative_rounding_boundary() {
    check(
        "const x = -9007199254740992;
         Math.sumPrecise([x, 1]) === -9007199254740991 &&
         Math.sumPrecise([x, -1]) === x &&
         Math.sumPrecise([x, -1, -Number.MIN_VALUE]) === -9007199254740994",
    );
}

/// An exact negative sum at the subnormal boundary needs no rounding,
/// whether supplied as one normal term or two subnormal terms.
#[test]
fn negative_smallest_normal() {
    check(
        "const normal = -2.2250738585072014e-308, tiny = Number.MIN_VALUE;
         Math.sumPrecise([normal]) === normal &&
         Math.sumPrecise([normal + tiny, -tiny]) === normal",
    );
}

/// Literals, strings, `BigInt` values and exact sums round the same halfway
/// integer. A distant unit breaks the tie in either direction.
#[test]
fn integer_rounding_agrees_across_representations() {
    check(
        "const low = 2 ** 160, half = 2 ** 107, high = low + 2 * half;
         const tie = BigInt(low) + BigInt(half);
         const n = tie + 1n, hex = '0x' + n.toString(16);
         0x10000000000000800000000000000000000000001 === high &&
         Number(hex) === high && parseInt(hex, 16) === high &&
         Number(tie) === low && Number(n) === high &&
         tie > low && -tie < -low && n < high && -n > -high &&
         Math.sumPrecise([low, half]) === low &&
         Math.sumPrecise([low, half, 1]) === high &&
         Math.sumPrecise([high, half, -1]) === high",
    );
}

/// The last finite binade rounds to infinity at the midpoint.
/// A unit below the midpoint must survive accumulation and conversion.
#[test]
fn integer_rounding_at_overflow() {
    check(
        "const max = Number.MAX_VALUE, half = 2 ** 970;
         const tie = BigInt(max) + BigInt(half), below = tie - 1n;
         const hex = '0x' + below.toString(16);
         Number(hex) === max && parseInt(hex, 16) === max &&
         Number(below) === max && below > max && -below < -max &&
         Number(tie) === Infinity && tie < Infinity &&
         Math.sumPrecise([max, half, -1]) === max &&
         Math.sumPrecise([max, half]) === Infinity",
    );
}
