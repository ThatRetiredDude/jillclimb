let n = 0,
  k = {
    toString() {
      n++;
      return "x";
    },
  },
  o = null;
try {
  o[k] = ++n;
  false;
} catch (e) {
  e instanceof TypeError && n === 1;
}
