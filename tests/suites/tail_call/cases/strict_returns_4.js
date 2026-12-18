"use strict";
function f(n) {
  if (!n) return 7;
  try {
    throw n;
  } catch (x) {
    return f(x - 1);
  }
}
f(128);
