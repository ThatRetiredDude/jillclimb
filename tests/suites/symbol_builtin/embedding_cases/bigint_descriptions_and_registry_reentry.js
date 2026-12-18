let n = -9007199254740993n;
let key = "-9007199254740993";
let nested;
let count = 0;
BigInt.prototype.toString = function() {
  throw 7;
};
let symbol = Symbol.for({
  toString() {
    count += 1;
    nested = Symbol.for(key);
    return n;
  },
});
symbol === nested && count === 1 && Symbol.keyFor(symbol) === key
  && Symbol(n).description === key && Symbol.for(0n) === Symbol.for("0");
