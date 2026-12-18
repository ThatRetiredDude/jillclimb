// Capture aliases, prototypes, private brands and closures over mutable cells.
class Counter {
    #n;
    constructor(seed) { this.#n = seed; }
    increment(delta = 1) { return this.#n += delta; }
}
class Derived extends Counter {
    step(...args) { return super.increment(...args); }
}
const counter = new Derived(38);
const bound = counter.step.bind(counter, 2);
const next = ((n) => () => ++n)(8);
const symbol = Symbol.for("shared");
const graph = {counter, [symbol]: -0, get value() { return next(); }};
graph.self = graph;
const proxy = new Proxy(graph, {
    get(target, key) { return key === "alias" ? target : target[key]; }
});
const entries = new Map([[counter, graph], [symbol, proxy]]);
const iterator = entries.values();
iterator.next();
const set = new Set([counter, symbol, counter]);

// Keep buffer views and cursors live, not just the results of operations.
const bytes = new Uint8Array([1, 2, 3, 4]);
const view = new DataView(bytes.buffer, 1);
const sparse = [null, , undefined, NaN, Infinity];
const pattern = /(?<name>[a-z]+)(\d+)/gu;
pattern.exec("one1 two2");
const text = "A\uD800🚀";
const big = (1n << 72n) + 3n;
const stamp = new Date("2000-01-02T03:04:05Z");
const format = new Intl.NumberFormat("en-US", {minimumFractionDigits: 2});
const failure = new TypeError("bad", {cause: graph});

// Try/finally and delegation must resume at their exact saved program counters.
let closed = false;
function* generate(seed) {
    try {
        const delta = yield seed;
        yield* [seed + delta, seed + 2 * delta];
    } finally {
        closed = true;
    }
}
const sequence = generate(40);
const first = sequence.next();

// Leave both a queued reaction and a suspended frame with private locals.
let release;
let trace = "";
const gate = new Promise(resolve => { release = resolve; });
async function wait({seed}) {
    trace += "start";
    const delta = await gate;
    return seed + delta;
}
wait({seed: 40}).then(n => { trace += "/" + n; });
Promise.resolve().then(() => { trace += "/queued"; });
first.value === 40 && !first.done && trace === "start";
