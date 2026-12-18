const F = create(), rx = /(,)/g;
if (!/(P)/.test("P")) throw 1;
rx.constructor = { [Symbol.species]: F.RegExp };
const parts = "a,b".split(rx);
if (
  !(parts instanceof Array) || parts.length !== 3 || parts[1] !== ","
  || RegExp.$1 !== "P" || F.RegExp.input !== "a,b"
) throw 2;
const i = rx[Symbol.matchAll](",x,");
if (i.next().value.index !== 0 || F.RegExp.rightContext !== "x,") throw 3;
const far = new F.RegExp("([0-9])", "g");
let log = "";
const text = RegExp.prototype[Symbol.replace].call(
  far,
  "a1b2",
  function(m, group) {
    log += F.RegExp.$1 + RegExp.$1;
    /(L)/.test("L");
    new F.RegExp("(M)").test("M");
    return group + m;
  },
);
text === "a11b22" && log === "2PML"
  && RegExp.$1 === "L" && F.RegExp.$1 === "M"
  && i.next().value.index === 2 && F.RegExp.leftContext === ",x"
  && F.RegExp.$1 === "," && RegExp.$1 === "L" && i.next().done;
