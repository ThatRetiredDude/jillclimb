"use strict";
function tail(n) {
  if (n) return tail(n - 1);
  return 42;
}
tail(30);
