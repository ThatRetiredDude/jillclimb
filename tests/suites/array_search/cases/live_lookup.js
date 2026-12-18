let p = new Proxy(
  {},
  {
    has() {
      Object.defineProperty(o, "0", { value: 7 });
      return true;
    },
    get() {
      throw 9;
    },
  },
);
let o = Object.create(p);
Object.defineProperty(o, "length", { value: 1 });
Array.prototype.indexOf.call(o, 7) === 0;
