var log = "";
var subject = {};
subject[Symbol.toPrimitive] = function(h) {
  log += h;
  return "xyz";
};
var needle = {};
Object.defineProperty(needle, Symbol.match, {
  get: function() {
    log += "match";
    return false;
  },
});
needle[Symbol.toPrimitive] = function(h) {
  log += h;
  return "y";
};
var offset = {};
offset[Symbol.toPrimitive] = function(h) {
  log += h;
  return 1;
};
String.prototype.startsWith.call(subject, needle, offset)
  && log === "stringmatchstringnumber";
