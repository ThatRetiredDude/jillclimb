// A queued reaction has no handler. Another reaches a private setter
// through a proxy and a bound method. Neither has run yet.
class Counter {
    total = 0;
    set #delta(n) { this.total += n; }
    add(n) { this.#delta = n; }
}
function schedule(x, longer) {
    const target = new Counter();
    const add = new Proxy(target.add.bind(target), {});
    Promise.resolve(x).then().then(add);
    Promise.resolve(longer).then(add);
    return {target, args: arguments, sum: () => x + longer};
}
const saved = schedule(40, 2);

// Array.fromAsync must recognize the wrapped constructor without
// invoking it again during restore.
const gate = Promise.withResolvers();
let result, calls = 0;
const Wrapped = new Proxy(Array, {
    construct(target, args) { calls++; return new target(...args); }
}).bind(null);
Array.fromAsync.call(Wrapped, {0: gate.promise, length: 1}).then(a => { result = a; });
saved.target.total === 0 && calls === 1 && !result
