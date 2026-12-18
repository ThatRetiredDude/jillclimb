var log = "";
var a = {};
a[Symbol.toPrimitive] = function(hint) {
  log += hint;
  return 12n;
};
var b = {};
b[Symbol.toPrimitive] = function(hint) {
  log += hint;
  return 16;
};
parseInt(a, b) === 18 && log === "stringnumber";
