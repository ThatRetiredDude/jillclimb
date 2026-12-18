let trace = "", later = {}, sym = Symbol();
let o = Object.create({
  set x(v) {
    trace += "S";
    later[sym] = v;
  },
});
let source = {
  get x() {
    trace += "G";
    return 42;
  },
};
Object.assign(o, source, null, later) === o && trace === "GS"
  && o[sym] === 42 && !Object.hasOwn(o, "x");
