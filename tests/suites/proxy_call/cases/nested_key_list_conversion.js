const marker = {}, key = Symbol();
let fail = true, trace = "";
const inner = new Proxy(
  {},
  {
    ownKeys() {
      return {
        length: {
          [Symbol.toPrimitive](hint) {
            if (hint !== "number") throw 1;
            trace += "L";
            if (fail) throw marker;
            return 1.9;
          },
        },
        get 0() {
          trace += "I";
          return key;
        },
        get 1() {
          throw 2;
        },
      };
    },
  },
);
const target = new Proxy(
  {},
  {
    isExtensible() {
      trace += "E";
      return true;
    },
  },
);
const outer = new Proxy(target, {
  ownKeys() {
    return {
      length: 2,
      0: "x",
      get 1() {
        trace += "O";
        return Reflect.ownKeys(inner)[0];
      },
    };
  },
});
try {
  Reflect.ownKeys(outer);
  throw 3;
} catch (e) {
  if (e !== marker || trace !== "OL") throw 4;
}
fail = false;
const keys = Reflect.ownKeys(outer);
trace === "OLOLIE" && keys.length === 2 && keys[0] === "x" && keys[1] === key;
