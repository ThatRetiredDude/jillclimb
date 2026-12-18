let v,
  p = new Proxy(
    {},
    {
      get(t, k, r) {
        v = r;
        return function() {
          "use strict";
          return this;
        };
      },
    },
  );
Reflect.deleteProperty(Number.prototype, "toString");
Object.setPrototypeOf(Number.prototype, p);
Object.prototype.toLocaleString.call(2) === 2 && v === 2;
