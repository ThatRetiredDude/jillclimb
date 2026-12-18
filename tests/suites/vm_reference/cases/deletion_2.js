let ran = false;
let k = {
  toString: function() {
    ran = true;
    return "x";
  },
};
try {
  delete null[k];
  false;
} catch (e) {
  !ran && e instanceof TypeError;
}
