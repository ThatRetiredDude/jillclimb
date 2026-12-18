let n = 0;
let k = {
  toString: function() {
    n = 1;
    return "p";
  },
};
let obj = { [k]: n };
obj.p === 1;
