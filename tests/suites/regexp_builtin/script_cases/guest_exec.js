let order = "";
const re = new RegExp("x");
const input = {
  toString: function() {
    order += "i";
    return 234;
  },
};
Object.defineProperty(re, "exec", {
  get: function() {
    order += "e";
    return function(v) {
      order += "c";
      if (v === "234") return {};
      if (v === "throw") throw 77;
      return false;
    };
  },
});
const hit = re.test(input);
let thrown = false;
try {
  re.test("throw");
} catch (n) {
  thrown = n === 77;
}
let rejected = false;
try {
  re.test(false);
} catch (e) {
  rejected = e instanceof TypeError;
}
hit && thrown && rejected && order === "iececec";
