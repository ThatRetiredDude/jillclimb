// Two mapped arguments objects must never share a parameter binding.
function frame(x, y) {
    return {args: arguments, read: () => x + y};
}
const first = frame(1, 2), second = frame(20, 22);
delete first.args[1];

// The derived constructor stamps its own class object with instance methods.
class Base { constructor() { return new.target; } }
class Stamp extends Base {
    #a() { return 41; }
    #b() { return this.#a() + 1; }
    static read() { return this.#b(); }
}
const stamped = new Stamp(), sym = Symbol();
Stamp[sym] = first;
class Pair {
    left = first;
    right = second;
}

// A tagged invalid escape keeps the raw string but no cooked value.
function template() { return (parts => parts)`\unicode`; }
const saved = template(), re = /x/g;
re[sym] = second;
const matches = "x".matchAll(re);
const view = new Uint8Array([4, 2]);
view.owner = second;
const sparse = [view, 1];
delete sparse[1];

// Keep both spent and live cursors, including a zip with a spent first input.
let seen = "";
for (const k in {a: 1, b: 2}) seen += k;
function* keys() {
    for (const k in {__proto__: null, a: 1, b: 2}) yield k;
}
const cursor = keys();
cursor.next();
const zip = Iterator.zip([[], [41, 42]], {mode: "longest", padding: [first, null]});
// Getting next succeeds; calling it must still fail after restore.
const broken = Iterator.zip([{[Symbol.iterator]() { return this; }, next: null}]);

// Cross the BigInt index threshold and retain registered and removed cells.
const large = Array.from({length: 40}, (_, i) => (1n << 80n) + BigInt(i));
const registry = new FinalizationRegistry(() => {});
registry.register(first, large[1]);
registry.register(second, large[2], view);
registry.unregister(view) && seen === "ab" && cursor.next().value === "b" &&
    zip.next().value[1] === 41
