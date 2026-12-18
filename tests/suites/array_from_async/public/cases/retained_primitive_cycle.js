let ok = false, box, log = "";
const proto = Object.getPrototypeOf(item), target = {};
Object.defineProperty(proto, "length", {
  get() {
    log += "L";
    box = this;
    return 2;
  },
});
Object.defineProperty(proto, "0", {
  get() {
    log += "G";
    return this;
  },
});
function C(n) {
  if (n !== 2) throw 1;
  log += "C";
  return target;
}
Array.fromAsync.call(C, item, function(v, i) {
  if (this !== target || v !== box) throw 2;
  log += i;
  if (i === 0) box[1] = box;
  return v;
}, target).then(a => {
  ok = log === "LCG01" && a === target && a.length === 2
    && a[0] === box && a[1] === box && box[1] === box
    && box.valueOf() === item;
});
!ok && log === "LCG";
