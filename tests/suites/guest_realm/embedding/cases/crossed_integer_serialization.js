"use strict";
const g = create(), n = 9007199254740993n;
const local = Object(n), foreign = g.Object(n);
let threw = false;
try {
  g.JSON.stringify(local);
} catch (e) {
  threw = e instanceof g.TypeError && !(e instanceof TypeError);
}
BigInt.prototype.toJSON = function() {
  return "local-" + typeof this;
};
g.BigInt.prototype.toJSON = function() {
  return "foreign-" + typeof this;
};
threw && BigInt.prototype.valueOf.call(foreign) === n
  && g.BigInt.prototype.valueOf.call(local) === n
  && g.JSON.stringify([local, n]) === "[\"local-object\",\"foreign-bigint\"]"
  && JSON.stringify([foreign, n]) === "[\"foreign-object\",\"local-bigint\"]";
