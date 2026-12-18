// Park both sides of yield* while an injected return is inside finally.
const token = {};
let order = "";
function* inner() {
    try { yield 1; }
    finally { order += "a"; yield 2; order += "b"; }
}
function* outer() {
    try { return yield* inner(); }
    finally { order += "c"; }
}
const chain = outer();
const start = chain.next();
const closing = chain.return(token);

// Keep the rejected reason through asynchronous cleanup. The generator
// has a saved argument window but must not enter its body until resume.
const gate = Promise.withResolvers();
let caught, original, entered = 0;
const source = {then(yes, no) { return no(token); }};
Promise.prototype.finally.call(source, () => gate.promise).catch(e => { original = e; });
(async () => {
    try { await Promise.reject(token); }
    catch (e) { caught = e; }
})();
async function* stream(value) {
    entered++;
    yield value;
}
const pending = stream(token);

// Each paused Array.fromAsync holds the same wrapper that its length
// getter observed. A second boxing would lose the self-reference.
let boxes = 0, units;
for (const input of [false, -0, 9007199254740993n, Symbol("item")]) {
    const proto = Object.getPrototypeOf(input);
    let box;
    Object.defineProperty(proto, "length", {get() { box = this; return 2; }});
    Object.defineProperty(proto, "0", {get() { return this; }});
    Array.fromAsync(input, (value, index) => {
        if (index === 0) box[1] = value;
        return value;
    }).then(a => {
        if (a[0] === box && a[1] === box && Object.is(box.valueOf(), input)) boxes++;
    });
}
const iterator = String.prototype[Symbol.iterator];
String.prototype[Symbol.iterator] = undefined;
Array.fromAsync("🚀").then(a => { units = a; });
String.prototype[Symbol.iterator] = iterator;

// A failed constructor may expose its executor. Undefined arguments
// leave it callable, but a non-callable argument consumes its one shot.
let empty, used, failures = 0;
function Empty(f) { empty = f; f(); }
function Used(f) { used = f; f(null); }
for (const ctor of [Empty, Used]) {
    try { Promise.withResolvers.call(ctor); }
    catch (e) { if (e instanceof TypeError) failures++; }
}
start.value === 1 && !closing.done && closing.value === 2 && order === "a" &&
    boxes === 0 && !units &&
    failures === 2 && entered === 0 && !caught && !original;
