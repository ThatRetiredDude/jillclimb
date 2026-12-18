"use strict";
function f(n) {
  try {
    return n && f(n - 1);
  } finally {
  }
}
f(128);
