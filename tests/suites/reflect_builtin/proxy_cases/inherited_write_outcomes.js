let o = Object.create(new Uint8Array(1)), p = new Proxy(o, {});
let value = {
  valueOf() {
    throw 1;
  },
};
Reflect.set(p, 1, value, o) && !Object.hasOwn(o, 1)
  && Reflect.set(p, 0, value, o) && o[0] === value;
