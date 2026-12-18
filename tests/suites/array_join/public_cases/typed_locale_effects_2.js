var a = new BigInt64Array([-2n, 3n]);
BigInt.prototype.toLocaleString = function() {
  "use strict";
  return this + 1n;
};
a.toLocaleString() === "-1,4";
