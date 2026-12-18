"use strict";
let exits = 0;
const result = (function f(n) {
  if (n === 2) return n + ++exits;
  try {
    throw 7;
  } catch (err) {
    return f(n - 3);
  }
})(300002);
result === 3 && exits === 1;
