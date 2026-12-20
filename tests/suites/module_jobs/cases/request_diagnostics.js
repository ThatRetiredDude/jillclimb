const Original = RangeError;
let conversions = 0, hooks = 0;
RangeError = function() {
  hooks++;
};
Object.defineProperty(Original.prototype, "message", {
  get() {
    hooks++;
  },
  set(v) {
    hooks++;
  },
});
const prefix = "λ🐈".repeat(4096) + "\n\"\\\ud800";
const requests = [prefix + "A", prefix + "B"];
const errors = [];
for (const name of requests) {
  import({
    toString() {
      conversions++;
      return name;
    },
  }).catch(e => errors.push(e));
}
