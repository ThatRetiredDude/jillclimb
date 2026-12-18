"use strict";
function f(n) {
  if (!n) return 7;
  try {
    return 8;
  } finally {
    return f(n - 1);
  }
}
f(128);
