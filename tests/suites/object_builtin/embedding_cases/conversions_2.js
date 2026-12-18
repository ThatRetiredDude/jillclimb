BigInt.prototype.toString = function() {
  throw 1;
};
let k = {}, n = -9007199254740993n, hint;
k[Symbol.toPrimitive] = function(h) {
  hint = h;
  return n;
};
let target = {};
Object.defineProperty(target, k, { value: 7 });
hint === "string" && Object.hasOwn(target, n)
  && target["-9007199254740993"] === 7;
