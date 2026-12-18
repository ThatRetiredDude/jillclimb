var a = new Uint8Array(0);
var i = {
  valueOf: function() {
    throw 7;
  },
};
var n;
try {
  a.at(i);
} catch (e) {
  n = e;
}
n === 7 && !a.includes(1, i) && a.lastIndexOf(undefined, i) === -1
  && a.indexOf(1, i) === -1;
