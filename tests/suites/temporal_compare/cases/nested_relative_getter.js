const cmp = Temporal.Duration.compare;
const a = { seconds: 1 }, b = { nanoseconds: 999999999 }, stop = {};
let trace = "", fail = false;
const opts = {
  get relativeTo() {
    trace += "r";
    a.seconds = 0;
    b.nanoseconds = 1000000001;
    if (cmp(a, b) !== -1) throw 17;
    trace += "c";
    if (fail) throw stop;
  },
};
const outer = cmp(a, b, opts);
fail = true;
let caught, invalid;
try {
  cmp(a, b, opts);
} catch (e) {
  caught = e;
}
try {
  cmp(null, b, opts);
} catch (e) {
  invalid = e instanceof TypeError;
}
outer === 1 && trace === "rcrc" && invalid && caught === stop
  && cmp(a, b) === -1;
