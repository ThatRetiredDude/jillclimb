// Keep a subclass with a private method, a home object and a static initializer.
class Parent {
    constructor(n) { this.n = n; this.target = new.target; }
    set value(n) { this.n = n; }
    get value() { return this.n; }
}
class Child extends Parent {
    static { this.instances = 0; }
    constructor(n) { super(n); Child.instances++; }
    #double(x) { return 2 * x; }
    owns(x) { return #double in x; }
    add(x) { super.value += this.#double(x); }
    remove() { delete super.value; }
}
const child = new Child(38);

// Retain a distinct loop environment per closure and an active prototype walk.
const offsets = [];
for (let i = 0; i < 3; i++) offsets.push(() => i);
const record = {__proto__: {tail: 5}, a: 3, b: 4, skip: 9};
function* properties() {
    for (const name in record) yield `${name}:${record[name]}`;
}
const names = properties();
function dropSkipped() { delete record.skip; }
const {skip, ...copy} = record;
const [left, , right] = offsets;

// Sloppy mode binds mapped arguments, Annex B functions and a with environment.
function capture(x) {
    const args = arguments;
    if (x) {
        function update(n) { x += n; return args[0]; }
    }
    return update;
}
const update = capture(40);
const scope = {n: 17, read() { return this.n; }};
let fromWith, removeBinding;
with (scope) {
    fromWith = () => read();
    removeBinding = () => delete n && typeof n === "undefined";
}
function invalidTarget() { fromWith() = 0; }
const fromEval = eval("let value = 6; () => value *= 7");
const dynamic = Function("x", "return x + 1");
const methods = {["run" + 1]: function() { return this === methods; }};
function template() { return ((parts) => parts)`first\n${child.n}last`; }
const parts = template();

// A failed disposal preserves both throws. Async cleanup must run only once.
let failure;
try {
    using resource = {[Symbol.dispose]() { throw child; }};
    throw record;
} catch (error) {
    failure = error;
}
const events = [];
async function collect() {
    await using resource = {[Symbol.asyncDispose]() { events.push("closed"); }};
    for await (const n of [1, 2]) events.push(n);
}
collect();
names.next().value === "a:3" && events.length === 0;
