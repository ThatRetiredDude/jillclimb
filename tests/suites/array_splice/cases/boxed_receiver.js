const a = Array.prototype.toSpliced.call("abc", 1, 1, "z");
if (a[0] !== "a" || a[1] !== "z" || a[2] !== "c") throw 1;
let seen;
Object.defineProperty(Number.prototype, "length", {
  get: function() {
    seen = this;
    this[0] = "old";
    return 1;
  },
  set: function(n) {
    if (this !== seen || n !== 1) throw 2;
  },
});
const old = Array.prototype.splice.call(5, 0, 1, "new");
seen instanceof Number && seen[0] === "new" && old[0] === "old";
