var hints = "";
var input = {};
input[Symbol.toPrimitive] = function(hint) {
  hints += hint;
  return 2020n;
};
BigInt.prototype.toString = function() {
  throw 12;
};
var caught = false;
try {
  new Date(input);
} catch (err) {
  caught = err instanceof TypeError;
}
caught && Date.parse(input) === 1577836800000 && hints === "defaultstring"
  && Date.parse(1970n) === 0;
