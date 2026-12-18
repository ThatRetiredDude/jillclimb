var unused = { Array: ["missing"] };
assert.throws(TypeError, function() {
  Array.prototype["missing"].call(null);
});
