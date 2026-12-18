let trace = "", item = 40, saved = 0;
const mask = {};
const holder = {
  get [Symbol.unscopables]() {
    trace += "u";
    return mask;
  },
  get invoke() {
    trace += "g";
    return function(n) {
      trace += this === holder ? "c" : "!";
      return n + 1;
    };
  },
  get item() {
    trace += "r";
    return 10;
  },
  set item(n) {
    trace += this === holder ? "w" : "!";
    saved = n;
  },
};
let make;
with (holder)
  make = function*() {
    "use strict";
    let increment = invoke(yield 2);
    item += yield increment;
    return item;
  };
let task = make();
let first = task.next();
mask.invoke = true;
let second = task.next(4);
mask.item = true;
let last = task.next(6);
first.value === 2 && !first.done && second.value === 5 && !second.done
  && last.done && last.value === 40 && saved === 16 && item === 40
  && trace === "ugcurwu";
