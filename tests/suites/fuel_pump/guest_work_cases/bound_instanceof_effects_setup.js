const base = function() {}, inner = base.bind(null);
const middle = inner.bind(null), outer = middle.bind(null);
const reads = [];
const proxy = new Proxy(
  {},
  {
    get(t, k, r) {
      reads.push(r);
      return undefined;
    },
  },
);
const shared = {};
Object.defineProperty(middle, Symbol.hasInstance, {
  get() {
    reads.push(this);
    Object.setPrototypeOf(shared, proxy);
    return undefined;
  },
});
Object.setPrototypeOf(inner, shared);
Object.setPrototypeOf(outer, shared);
Object.defineProperty(base, Symbol.hasInstance, {
  value(x) {
    reads.push(this);
    return x === 42;
  },
});
