// Invoke some element callbacks synchronously so a single checkpoint has
// fulfilled, rejected and pending entries, not just pending reactions.
const gate = Promise.withResolvers();
const failure = Promise.withResolvers();
const token = {};
function Direct(executor) { return new Promise(executor); }
Direct.resolve = value => value;
const yes = {then(resolve) { resolve(token); }};
let secondAttempt;
const no = {then(resolve, reject) { secondAttempt = resolve; reject(token); }};
let values, errors, states;
Promise.all.call(Direct, [gate.promise, yes]).then(xs => { values = xs; });
Promise.any.call(Direct, [failure.promise, no]).catch(e => { errors = e; });
Promise.allSettled.call(Direct, [yes, no, gate.promise]).then(xs => { states = xs; });

// Leave a finally thunk waiting for cleanup and a thenable assimilation job
// ahead of a ready reaction. The cleanup may not replace the original value.
let original, trace = "";
const source = {then(fulfilled) { return fulfilled(token); }};
Promise.prototype.finally.call(source, () => gate.promise).then(v => { original = v; });
Promise.resolve({then(resolve) { trace += "a"; resolve(3); resolve(9); }})
    .finally(() => { trace += "c"; })
    .then(n => { trace += n; });
Promise.resolve().then(() => { trace += "b"; });

// Executing and draining generators own separate queues. A return before
// first entry must skip the body and its finally block.
let entered = 0, closed = 0, executing = "", draining = "";
async function* stream(seed = 40) {
    entered++;
    try { yield seed + await gate.promise; }
    finally { closed++; }
}
const running = stream(), skipped = stream();
running.next().then(r => { if (!r.done && r.value === 42) executing += "n"; });
running.return(token).then(r => { if (r.done && r.value === token) executing += "r"; });
running.throw(token).catch(e => { if (e === token) executing += "t"; });
skipped.return(gate.promise).then(r => { if (r.done && r.value === 2) draining += "r"; });
skipped.next().then(r => { if (r.done && r.value === undefined) draining += "n"; });
skipped.throw(7n).catch(e => { if (e === 7n) draining += "t"; });

// Native Array.fromAsync continuations retain either an indexed source or
// an iterator, together with the mapper, receiver and output capability.
let indexed, iterated;
const items = {0: gate.promise, 1: 0, length: 2};
Array.fromAsync(items, function (v, i) { return v + i + this.offset; }, {offset: 1})
    .then(xs => { indexed = xs; });
Array.fromAsync([gate.promise, token]).then(xs => { iterated = xs; });

// Preserve pending abrupt completion through await and both disposers.
let cleanup = "", suppressed;
async function dispose() {
    using first = {[Symbol.dispose]() { cleanup += "s"; throw token; }};
    await using last = {[Symbol.asyncDispose]() { cleanup += "a"; return gate.promise; }};
    throw 13n;
}
dispose().catch(e => { suppressed = e; });
trace === "" && entered === 1 && closed === 0 && cleanup === "a";
