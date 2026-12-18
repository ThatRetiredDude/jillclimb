let o = {};
let k = {
  toString: function() {
    throw o;
  },
};
try {
  delete o[k];
  false;
} catch (e) {
  e === o;
}
