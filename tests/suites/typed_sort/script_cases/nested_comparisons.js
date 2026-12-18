function nested(n) {
  var a = new Uint16Array([2, 1]);
  a.sort(function(x, y) {
    return {
      valueOf: function() {
        return n > 0 ? (x - y) * nested(n - 1) : x - y;
      },
    };
  });
  return a.at(0);
}
nested(32) === 1;
