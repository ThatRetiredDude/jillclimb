const other = create();
const key = Symbol.hasInstance;
const target = () => 0;
let handler = other.Function.prototype[key];
Object.defineProperty(target, key, {
  get() {
    return handler;
  },
});
const bound = target.bind(null);
function failsIn(ctor, expected) {
  try {
    ({}) instanceof ctor;
  } catch (e) {
    return Object.getPrototypeOf(e) === expected.prototype;
  }
  return false;
}
const crossed = failsIn(target, other.TypeError)
  && failsIn(bound, other.TypeError)
  && failsIn(other.parseInt, other.TypeError);
handler = null;
const fallback = failsIn(bound, TypeError) && !(0 instanceof other.parseInt);
handler = other.Function.prototype[key];
const reason = {};
Object.defineProperty(target, "prototype", {
  get() {
    throw reason;
  },
});
try {
  ({}) instanceof bound;
  false;
} catch (e) {
  e === reason && crossed && fallback;
}
