// Distinct field lists share a property name. The twice-bound constructor
// must still reach the first class, not its intermediate wrapper.
class First { value = 1; }
class Second { value = 2; }
class Third { value = 3; }
class Fourth { value = 4; }
const Bound = First.bind(null).bind(null);

// Two cursors have crossed the same combining sequence at different offsets.
const parts = new Intl.Segmenter("en").segment("a\u0301bc");
const early = parts[Symbol.iterator](), late = parts[Symbol.iterator]();
early.next();
late.next();
late.next();

// A shared source makes the order of the restored zip keys observable.
let calls = 0;
const input = {next() { return {value: calls++}; }};
const key = Symbol("a");
const rows = Iterator.zipKeyed({[key]: input, b: input, a: input, c: input});
calls === 0;
