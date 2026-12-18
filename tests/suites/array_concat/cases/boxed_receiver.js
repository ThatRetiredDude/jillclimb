const c = Array.prototype.concat;
const first = c.call("xy", "z");
if (
  !(first[0] instanceof String) || first[0].valueOf() !== "xy"
  || first[1] !== "z"
) throw 1;
let seen;
Object.defineProperty(String.prototype, Symbol.isConcatSpreadable, {
  get: function() {
    seen = this;
    return this.length > 1;
  },
});
const second = c.call("x");
if (second[0] !== seen || typeof seen !== "object") throw 2;
const last = c.call("yz");
last.length === 2 && last[0] === "y" && last[1] === "z";
