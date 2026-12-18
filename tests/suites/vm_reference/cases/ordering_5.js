let obj = {};
let key = {
  toString: function() {
    throw obj;
  },
};
try {
  obj[key];
  false;
} catch (e) {
  e === obj;
}
