const error = {};
let count = 0;
const a = {
  valueOf: function() {
    count++;
    throw error;
  },
};
const b = {
  valueOf: function() {
    count++;
    return 42;
  },
};
let caught = false;
try {
  Math.max(NaN, a, b);
} catch (e) {
  caught = e === error;
}
caught && count === 1;
