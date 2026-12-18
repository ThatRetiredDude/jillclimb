BigInt.prototype.toString = function() {
  throw 17;
};
var a = new BigUint64Array([-1n, 0n]);
a.join(2n) === "1844674407370955161520"
  && a.toString() === "18446744073709551615,0";
