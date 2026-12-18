const other = create(), methods = other.Array.prototype;
const target = [12, , 3];
let rejected;
const proxy = new Proxy(target, {
  get(t, k, r) {
    if (r !== proxy) throw 1;
    return t[k];
  },
  set(t, k, v, r) {
    if (r !== proxy) throw 2;
    if (k === "1") {
      rejected = v;
      return false;
    }
    t[k] = v;
    return true;
  },
});
const compare = (a, b) => ({
  valueOf() {
    return a - b;
  },
});
const copy = methods.toSorted.call(proxy, compare);
if (target[0] !== 12 || 1 in target) throw 3;
let refused = false;
try {
  methods.sort.call(proxy, compare);
} catch (e) {
  refused = Object.getPrototypeOf(e) === other.TypeError.prototype;
}
refused && rejected === 12 && methods !== Array.prototype
  && Object.getPrototypeOf(copy) === methods
  && copy[0] === 3 && copy[1] === 12 && Object.hasOwn(copy, 2)
  && copy[2] === undefined && target[0] === 3 && !(1 in target)
  && target[2] === 3;
