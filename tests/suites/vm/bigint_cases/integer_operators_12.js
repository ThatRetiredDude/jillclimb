let trace = "";
let l = {
  valueOf: function() {
    trace += "L";
    return 7n;
  },
};
let r = {
  valueOf: function() {
    trace += "R";
    return l - 3n;
  },
};
l * r === 28n && trace === "LRL";
