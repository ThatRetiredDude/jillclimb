let trace = 0;
let input = {
  valueOf: function() {
    trace = 2;
    return 1n;
  },
  toString: function() {
    trace = 1;
    return -9007199254740993n;
  },
};
`x${input}:${trace}` === "x-9007199254740993:1";
