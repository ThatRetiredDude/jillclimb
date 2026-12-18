let n = 520;
let obj = { p: "p" };
let k = {
  toString: function() {
    return --n ? obj[k] : "p";
  },
};
try {
  obj[k] === "p";
} catch (e) {
  false;
}
