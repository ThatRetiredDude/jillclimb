let o = {
    x: 1,
    get [Symbol.unscopables]() {
      delete this.x;
    },
  },
  f;
with (o)
  f = function() {
    "use strict";
    return typeof x;
  };
try {
  f();
  false;
} catch (e) {
  e instanceof ReferenceError;
}
