// A spread list and a for-in enumerator reuse the same private register.
// One generator is still at entry and one has already visited the first key.
function* values() {
    const pair = Array.of(...["A", "B"]);
    for (const key in pair) yield pair[key];
}
const fresh = values(), active = values();
const head = active.next();

// Leave pending keys on the prototype and visited keys on both levels.
function* keys() {
    const obj = {__proto__: {a: 0, d: 1, e: 2, f: 3, g: 4}, a: 1, b: 2, c: 3};
    for (const key in obj) yield key;
}
const inherited = keys();
const prefix = Array.from({length: 4}, () => inherited.next().value);

// Park an injected return at the yield itself, not an await in the body.
const gate = Promise.withResolvers();
let yielded, closed, cleanups = 0;
async function* channel() {
    try { yield 1; }
    finally { cleanups++; }
}
const request = channel();
request.next().then(item => {
    yielded = item;
    return request.return(gate.promise);
}).then(item => { closed = item; });
head.value === "A" && !head.done && prefix.join() === "a,b,c,d"
