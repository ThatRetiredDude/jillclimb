var pattern = {}, value = {};
value.toString = function() {
  throw 0;
};
pattern[Symbol.split] = function(s, limit) {
  if (this === pattern && s === value && limit === value) return value;
};
pattern[Symbol.replace] = function(s, replacement) {
  if (this === pattern && s === value) throw replacement;
};
var result = String.prototype.split.call(value, pattern, value);
var caught;
try {
  String.prototype.replace.call(value, pattern, result);
} catch (e) {
  caught = e;
}
result === value && caught === result;
