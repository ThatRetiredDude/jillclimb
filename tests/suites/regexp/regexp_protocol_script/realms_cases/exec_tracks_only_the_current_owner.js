const F = create(), far = new F.RegExp("(.)"), near = /(.)/;
if (
  !near.test("P") || !far.test("F") || RegExp.$1 !== "P" || F.RegExp.$1 !== "F"
) throw 1;
const borrowed = near.exec.call(far, "A");
const remote = far.exec.call(near, "B");
if (
  !(borrowed instanceof Array) || borrowed[1] !== "A"
  || !(remote instanceof F.Array) || remote[1] !== "B"
  || RegExp.$1 !== "P" || F.RegExp.$1 !== "F"
) throw 2;
const test = RegExp.prototype.test;
if (!test.call(far, "C") || F.RegExp.$1 !== "C") throw 3;
far.exec = null;
test.call(far, "D") && RegExp.$1 === "P" && F.RegExp.$1 === "C";
