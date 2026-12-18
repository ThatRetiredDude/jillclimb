const a = [3, 1, 2];
const sentinel = {};
function comparator(x, y) {
  return JSON.parse("1", function(k, v) {
    return [4, 2].sort(function(a, b) {
      return a - b;
    })[0] - v;
  }) * (x - y);
}
try {
  JSON.stringify(a, function() {
    a.sort(function() {
      JSON.parse("1", function() {
        throw sentinel;
      });
    });
  });
  throw 99;
} catch (e) {
  if (e !== sentinel || a[0] !== 3) throw 98;
}
JSON.stringify({ a: a }, function(k, v) {
  if (k === "a") return v.sort(comparator);
  return v;
}) === "{\"a\":[1,2,3]}";
