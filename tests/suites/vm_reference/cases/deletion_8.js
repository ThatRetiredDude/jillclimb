let o = {};
let k = {
  toString: function() {
    Object.defineProperty(o, "x", { value: 2 });
    return "x";
  },
};
!(delete o[k]) && o.x === 2;
