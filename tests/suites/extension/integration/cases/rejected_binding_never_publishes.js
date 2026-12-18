const target = {}, fixed = Object.preventExtensions(Object.create(null));
let calls = 0;
const traps = new Proxy(
  {},
  {
    get() {
      calls++;
      throw 1;
    },
  },
);
const proxy = new Proxy(target, traps);
fixed;
