let a = [1, 2];
let sep = {
  toString: function() {
    a[0] = 3;
    a[2] = 4;
    return "-";
  },
};
a.join(sep) === "3-2" && a.length === 3;
