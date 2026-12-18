let n = 80;
let p = {
  toString: function() {
    return --n ? [2, p].join("") : "x";
  },
};
try {
  [2, p].join("").length === 81;
} catch (e) {
  false;
}
