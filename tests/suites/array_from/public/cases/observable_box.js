let seen;
Object.defineProperty(Number.prototype, "length", {
  value: 2,
  configurable: true,
});
Object.defineProperty(Number.prototype, "0", {
  get: function() {
    "use strict";
    this[1] = 7;
    return this;
  },
});
let first = Array.from(3);
Object.defineProperty(Number.prototype, "length", {
  get: function() {
    "use strict";
    seen = this;
    return 2;
  },
});
let second = Array.from(3);
first[0] !== seen && second[0] === seen && first[0].valueOf() === 3
  && first[1] === 7 && second[1] === 7;
