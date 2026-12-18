const n = 9007199254740993n;
let caught = false;
try {
  JSON.stringify(n);
} catch (e) {
  caught = e instanceof TypeError;
}
BigInt.prototype.toJSON = function(k) {
  "use strict";
  if (k !== "n" || this !== n) throw 1;
  return JSON.rawJSON(this);
};
JSON.stringify({ n: n }) === "{\"n\":9007199254740993}" && caught;
