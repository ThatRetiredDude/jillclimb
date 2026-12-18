const privateName = "private value";
const original = TypeError;
let calls = 0;
TypeError = () => {
  ++calls;
};
Object.defineProperty(original.prototype, "message", {
  set(x) {
    ++calls;
  },
});
let first, second, effects = 0;
try {
  privateName = ++effects;
} catch (e) {
  first = e;
}
try {
  [privateName] = [++effects];
} catch (e) {
  second = e;
}
const attr = Object.getOwnPropertyDescriptor(first, "message");
first instanceof original && second instanceof original && first !== second
  && calls === 0 && effects === 2 && privateName === "private value"
  && attr.value === "cannot reassign an immutable binding"
  && attr.value === second.message && attr.writable && attr.configurable
  && !attr.enumerable;
