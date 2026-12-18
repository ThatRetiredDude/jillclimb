BigInt.prototype.toString = function() {
  throw "wrong function";
};
const value = BigInt("9007199254740993");
const e = Error(value);
e.name = value;
e.message === "9007199254740993"
  && String(e) === "9007199254740993: 9007199254740993";
