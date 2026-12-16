// Cover grammar must not turn an invalid target into a runtime error.
let ran = false;
for (const source of [
    "[...tail = []] = [1]",
    "[...tail, last] = [1]",
    "[...tail,] = [1]",
    "[this] = [1]",
    "[false] = [1]",
    "[tr\\u0075e] = [1]",
    "[n\\u{75}ll] = [1]",
    "for (async of []) {}",
    "for (box?.async of []) {}",
    "for (+async of []) {}",
    "for (x, async of []) {}",
    "({x = 2})",
    "function* f() { [yield {x = 2}] = [3] }",
    "function* f() { [yield* {x = 2}] = [3] }",
    "function* f() { ({x: yield {y = 2}} = {}) }"
]) {
    throws(SyntaxError, () => eval("ran = true; " + source));
}
check(!ran);
throws(SyntaxError, () => Function("var tr\\u0075e = 1;"));
for (const name of ["eval", "arguments"]) {
    for (const pattern of ["{X}", "{X = 1}", "{p:X}", "[X = 1]"]) {
        const lhs = pattern.replace("X", name);
        throws(SyntaxError, () => eval("'use strict'; (" + lhs + " = [])"));
    }
}
const box = {};
let async, tail;
for (box.async of [8]) {}
for ((async) of [6]) {}
[...tail] = [async, box.async];
check(tail[0] === 6 && tail[1] === 8);

// Nullish patterns fail even with no bindings or only a rest binding.
for (const missing of [null, undefined]) {
    throws(TypeError, () => { const {} = missing; });
    throws(TypeError, () => { const { ...copy } = missing; });
    throws(TypeError, () => { const { id } = missing; });
    function nested({ node: { id } = missing }) { return id; }
    throws(TypeError, () => nested({}));
    throws(TypeError, () => nested({ node: missing }));
    check(nested({ node: { id: 5 } }) === 5);
}

// Class names and constants are immutable. Earlier writes still take effect.
let before;
throws(TypeError, () => {
    class Entry { static { [before, Entry] = [2, 3]; } }
});
check(before === 2);
throws(TypeError, () => {
    class Item { static value = ({ a: before, b: Item = 0 } = { a: 4 }); }
});
check(before === 4);
const key = 1;
throws(TypeError, () => { for ({ key } in { a: 2 }) {} });
throws(TypeError, () => { for ({ key } of [{ key: 3 }]) {} });
check(key === 1);
true;
