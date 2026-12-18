// A named expression and a sloppy direct eval leave different bindings alive.
const self = function named() { return () => named; };
const identity = self();
function expose() {
    eval("var local = 40");
    return () => ++local;
}
const count = expose();
const key = Symbol("instance");
// Intern the second private name first, in an unrelated scope.
class Earlier { #second; }
class Box {
    #first = count();
    #second = 1;
    [key] = this.#first + this.#second;
}
const tokens = new Set([undefined, null, false, Symbol.for("token"), Symbol.for("x")]);

// Resolve the assignment before suspension. The unresolvable reference must
// not start pointing at the with object just because it now has that key.
const scope = {};
function* assign() {
    with (scope) { late = yield 42; }
}
const pending = assign();
const answer = pending.next().value;
scope.late = 0;

// No script is on the stack when the job calls the eval builtin.
Promise.resolve("globalThis.detached = () => 42").then(eval);
answer === 42
