var integer = 18446744073709551617n;
var digits = "18446744073709551617";
BigInt.prototype.toString = function() {
  throw 9;
};
var object = {};
object[Symbol.toPrimitive] = function(h) {
  return integer;
};
String(object) === digits
  && "".concat(integer, object) === digits + digits
  && String.raw({ raw: [integer, "!"] }, object) === digits + digits + "!"
  && "xx".replaceAll("x", function() {
    return object;
  }) === digits + digits;
