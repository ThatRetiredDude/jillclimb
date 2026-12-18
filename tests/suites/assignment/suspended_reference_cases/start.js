let trace = "", name = "x";
const key = {
  toString() {
    trace += "K";
    return name;
  },
};
const receiver = {
  get x() {
    trace += "G";
    return null;
  },
  set x(v) {
    trace += "S";
    this.saved = v;
  },
};
let base = receiver;
function* assign() {
  try {
    return base[yield "key"] ??= yield "value";
  } finally {
    trace += "F";
  }
}
const it = assign();
const first = it.next();
base = null;
first.value === "key" && !first.done && trace === "";
