const proto = new Proxy(
  {},
  {
    get(t, k, r) {
      if (k !== "join") throw 1;
      return function() {
        "use strict";
        return this === r && this.valueOf() === true;
      };
    },
  },
);
Object.setPrototypeOf(Boolean.prototype, proto);
Array.prototype.toString.call(true);
