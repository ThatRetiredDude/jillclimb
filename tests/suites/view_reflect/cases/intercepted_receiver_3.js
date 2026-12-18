var t = new Uint8Array([7]),
  v = {
    valueOf() {
      throw 1;
    },
  },
  log = "";
var r = new Proxy(
  {},
  {
    getOwnPropertyDescriptor() {
      log += "g";
      return {
        configurable: true,
        set: function() {
          throw 2;
        },
      };
    },
    defineProperty() {
      throw 3;
    },
  },
);
!Reflect.set(t, 0, v, r) && log === "g" && t[0] === 7;
