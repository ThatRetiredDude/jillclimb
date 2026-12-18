"use strict";
const root = [, null], inner = new Array(3);
Object.defineProperty(inner, "0", {
  get() {
    inner[2] = undefined;
    Object.defineProperty(inner, "3", {
      get() {
        throw 1;
      },
    });
    return this;
  },
});
let count = 0;
const result = root.flatMap(function(value, i, obj) {
  if (this !== undefined || value !== null || i !== 1 || obj !== root)
    throw 2;
  count++;
  return inner;
});
count === 1 && result.length === 2 && result[0] === inner
  && (1 in result) && result[1] === undefined;
