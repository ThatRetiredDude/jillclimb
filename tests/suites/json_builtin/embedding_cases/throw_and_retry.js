const sentinel = {};
try {
  JSON.stringify([0], function(k, v) {
    if (k === "0")
      JSON.parse("1", function() {
        throw sentinel;
      });
    return v;
  });
  throw 99;
} catch (e) {
  if (e !== sentinel) throw 98;
}
JSON.stringify(JSON.parse("[1]"), function(k, v) {
  return v;
}) === "[1]";
