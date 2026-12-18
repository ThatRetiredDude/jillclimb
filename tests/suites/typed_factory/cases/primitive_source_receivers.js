"use strict";
let n = 0, seen;
Object.defineProperty(Number.prototype, Symbol.iterator, {
  get() {
    if (this !== 5) throw 1;
    n++;
    return null;
  },
});
Object.defineProperty(Number.prototype, "length", {
  get() {
    if (typeof this !== "object") throw 2;
    seen = this;
    n++;
    return 1;
  },
});
Object.defineProperty(Number.prototype, "0", {
  get() {
    if (this !== seen) throw 3;
    n++;
    return 27;
  },
});
Uint8Array.from(5)[0] === 27 && n === 3;
