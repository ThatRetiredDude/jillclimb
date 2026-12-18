var parsed = 0, serialized = 0;
(function(parse, stringify) {
  JSON.parse = function(s) {
    var v = parse(s);
    parsed++;
    return v;
  };
  JSON.stringify = function(s) {
    var v = stringify(s);
    serialized++;
    return v;
  };
})(JSON.parse, JSON.stringify);
