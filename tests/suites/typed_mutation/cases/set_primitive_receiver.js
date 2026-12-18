let a = new Uint8Array(2), seen;
Object.defineProperty(Number.prototype, "length", {
  get: function() {
    "use strict";
    seen = this;
    this[0] = 7;
    return 2;
  },
});
Object.defineProperty(Number.prototype, "1", {
  get: function() {
    "use strict";
    return seen === this ? this[0] + 1 : 0;
  },
});
a.set(42) === undefined && seen.valueOf() === 42 && a[0] === 7 && a[1] === 8;
