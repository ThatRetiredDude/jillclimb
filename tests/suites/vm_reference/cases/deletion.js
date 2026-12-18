let o = {
  get x() {
    throw 1;
  },
};
let n = 0;
let key = {
  toString: function() {
    ++n;
    return "x";
  },
};
delete o[key] && n === 1 && o.x === undefined;
