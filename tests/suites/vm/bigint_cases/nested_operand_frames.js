let n = 520;
let x = {
  valueOf: function() {
    return --n ? -x : 1n;
  },
};
try {
  -x === 1n;
} catch (e) {
  false;
}
