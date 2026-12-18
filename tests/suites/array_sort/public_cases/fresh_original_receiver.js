const proto = new Proxy(
  {},
  {
    has(t, k) {
      if (k !== "0") return false;
      Object.defineProperty(a, k, { value: 7, writable: true });
      return true;
    },
    get() {
      throw 1;
    },
    set() {
      throw 2;
    },
  },
);
const a = Object.create(proto);
Object.defineProperty(a, "length", { value: 2 });
Array.prototype.sort.call(a) === a && a[0] === 7;
