let order = 0;
const left = {
  valueOf: function() {
    order = 1;
    return "2";
  },
};
const right = {};
right[Symbol.toPrimitive] = function(hint) {
  if (hint === "number") order = order * 10 + 2;
  return Math.floor(3.9);
};
Math.pow(left, right) === 8 && order === 12;
