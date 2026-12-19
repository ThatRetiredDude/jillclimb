let trace = "", caught = false;
const sentinel = {}, a = [1, 2, 3];
const source = {
  first: 7,
  get length() {
    trace += "g";
    return {
      valueOf() {
        trace += "n";
        if (trace === "gnn") throw sentinel;
        return 1;
      },
    };
  },
  last: 9,
};
try {
  Object.assign(a, source);
} catch (e) {
  caught = e === sentinel;
}
const refused = new Proxy(a, {
  set() {
    return false;
  },
});
try {
  Object.assign(refused, { last: 11 });
} catch (e) {
  if (e instanceof TypeError) trace += "r";
}
caught && trace === "gnnr" && a.first === 7 && a.length === 3
  && a.last === undefined && Object.assign(a, { length: 1 }) === a
  && a.length === 1;
