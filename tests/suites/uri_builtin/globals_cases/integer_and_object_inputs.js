const n = -9007199254740993n;
const s = "-9007199254740993";
BigInt.prototype.toString = function() {
  throw 1;
};
let seen = "";
const obj = {};
obj[Symbol.toPrimitive] = function(hint) {
  if (this !== obj) throw 2;
  seen += hint;
  return n;
};
encodeURI(n) === s && encodeURIComponent(obj) === s
  && decodeURI(n) === s && decodeURIComponent(n) === s
  && escape(n) === s && unescape(n) === s && seen === "string";
