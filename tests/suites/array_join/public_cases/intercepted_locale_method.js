const opts = {};
const proto = new Proxy(
  {},
  {
    get(t, k, r) {
      if (k !== "toLocaleString" || r !== 7) throw 1;
      return function(l, o) {
        "use strict";
        if (this !== r || l !== "en" || o !== opts) throw 2;
        return "seven";
      };
    },
  },
);
delete Number.prototype.toLocaleString;
Object.setPrototypeOf(Number.prototype, proto);
[7, null].toLocaleString("en", opts) === "seven,"
  && new Int8Array([7]).toLocaleString("en", opts) === "seven";
