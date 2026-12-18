"use strict";
let read, inc, caught;
function f(n) {
  if (!n) return;
  {
    let k = n;
    if (n === 21) {
      read = () => k;
      inc = () => ++k;
    }
    try {
      throw k - 1;
    } catch (e) {
      if (e === 7) caught = () => e;
      return f(e);
    }
  }
}
f(256);
(() => read() === 21 && inc() === 22 && read() === 22 && caught() === 7);
