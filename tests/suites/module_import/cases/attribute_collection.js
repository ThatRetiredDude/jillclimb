let trace = "", reason = {};
let spec = {
  toString() {
    trace += "a";
    return "dep";
  },
};
let attrs = {
  get first() {
    trace += "c";
    return false;
  },
  get last() {
    trace += "d";
    throw reason;
  },
};
let opts = Object.create({
  get with() {
    if (this === opts) trace += "b";
    return attrs;
  },
});
import(spec, opts).catch(e => {
  if (e === reason) trace += "!";
});
trace === "abcd";
