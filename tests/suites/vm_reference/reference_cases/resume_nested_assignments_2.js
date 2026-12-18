"use strict";
total = 50;
Object.defineProperty(globalThis, "item", {
  get() {
    trace += "g";
    return inner;
  },
  set(value) {
    if (this !== globalThis || value !== 4 || inner !== 4) throw "order";
    trace += "S";
    if (fail) throw "stop";
  },
});
let result, caught;
try {
  result = it.next(4);
} catch (error) {
  caught = error;
}
it.next().done && inner === 4 && (fail
  ? caught === "stop" && total === 50 && trace === "GS0"
  : result.done && result.value === 9 && total === 9 && trace === "GS01g2");
