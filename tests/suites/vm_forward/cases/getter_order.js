let trace = 0;
const list = {
  get length() {
    trace = trace * 10 + 1;
    return {
      valueOf() {
        trace = trace * 10 + 2;
        return 3.8;
      },
    };
  },
  get 0() {
    trace = trace * 10 + 3;
    this[1] = 4;
    return 7;
  },
  1: 5,
};
function f(a, b, c) {
  "use strict";
  if (this !== 19 || c !== undefined) throw 1;
  return trace * 100 + a * 10 + b;
}
f.apply(19, list);
