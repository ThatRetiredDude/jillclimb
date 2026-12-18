let trace = "", calls = 0;
function group(v, i) {
  "use strict";
  if (this !== undefined || arguments.length !== 2) throw 1;
  trace += v + ":" + i + " ";
  return 0;
}
Object.defineProperty(Array.prototype, "1", {
  set() {
    calls++;
  },
});
let a = Map.groupBy([3, 4], group).get(0), b = Object.groupBy([3, 4], group)[0];
trace === "3:0 4:1 3:0 4:1 " && calls === 0
  && Object.hasOwn(a, 1) && a[1] === 4 && Object.hasOwn(b, 1) && b[1] === 4;
