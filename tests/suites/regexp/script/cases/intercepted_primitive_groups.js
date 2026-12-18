let wrapper, reads = 0;
Object.setPrototypeOf(
  Number.prototype,
  new Proxy(Object.prototype, {
    get(target, key, receiver) {
      if (key.length !== 3 || key.charCodeAt(1) !== 0xd800) throw 1;
      if (wrapper && receiver !== wrapper) throw 2;
      wrapper = receiver;
      return {
        toString() {
          Object.defineProperty(wrapper, "later", { value: "Y" });
          return ++reads;
        },
      };
    },
  }),
);
Reflect.get = function() {
  throw 3;
};
const re = {
  flags: "",
  exec() {
    return { 0: "x", groups: 42 };
  },
};
const text = RegExp.prototype[Symbol.replace].call(
  re,
  "x",
  "$<a\ud800b>-$<later>-$<a\ud800b>",
);
text === "1-Y-2" && reads === 2 && wrapper.valueOf() === 42;
