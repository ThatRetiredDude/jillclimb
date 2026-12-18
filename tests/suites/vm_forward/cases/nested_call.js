function f(x) {
  "use strict";
  return this + x;
}
Function.prototype.call.apply(f, [7, 5]);
