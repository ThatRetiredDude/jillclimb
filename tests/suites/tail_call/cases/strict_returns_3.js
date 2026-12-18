"use strict";
let o = {
  a(n, x) {
    return n ? this.b(x, n - 1) : x;
  },
  b(x, n) {
    return (0, this.a(n, x));
  },
};
o.a(128, 7);
