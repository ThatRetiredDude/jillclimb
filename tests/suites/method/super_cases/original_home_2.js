"use strict";
let o = {
  __proto__: {
    get x() {
      return this;
    },
  },
  f() {
    return super.x;
  },
};
let f = o.f;
f() === undefined && f.call(null) === null && f.call(3) === 3;
