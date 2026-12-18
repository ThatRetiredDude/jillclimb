let d = Object.create(new Proxy(
  {},
  {
    has(t, k) {
      if (k === "value") {
        Reflect.setPrototypeOf(d, { value: 11 });
        return true;
      }
      return false;
    },
    get() {
      throw 9;
    },
  },
));
let t = {};
Reflect.defineProperty(t, "x", d) && t.x === 11;
