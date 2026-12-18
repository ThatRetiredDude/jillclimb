let mark = {};
let sep = {
  toString: function() {
    throw mark;
  },
};
try {
  [].join(sep);
  false;
} catch (e) {
  e === mark;
}
