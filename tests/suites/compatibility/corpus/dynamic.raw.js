// Direct eval captures a private name. Identical source in a second class
// must not share its brand. Its spelling includes a real, unpaired UTF-16 unit.
const text = "o => #n in o && ['\u{F0000}\uD800', ++o.#n]";
function make() {
    return class {
        #n = 40;
        static read = eval(text);
    };
}
const First = make(), Second = make(), a = new First(), b = new Second();

// A dynamic generator retains both its raw source and a pending disposer.
const Generator = (function* () {}).constructor;
const body = "using held = resource; yield String.raw`\uDFFF\\uD800`; return read(obj);";
const generate = Generator("resource", "read", "obj", body);
let closed = 0;
const iterator = generate({[Symbol.dispose]() { closed++; }}, First.read, a);
const head = iterator.next();
!head.done && head.value === "\uDFFF\\uD800" && closed === 0 && First.read(a)[1] === 41;
