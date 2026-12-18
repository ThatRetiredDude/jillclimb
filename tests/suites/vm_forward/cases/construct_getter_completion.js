const marker = {};
let entered = 0;
let reads = 0;
function C(value) {
  entered++;
  this.value = value;
}
const alternate = C.bind(null);
Reflect.setPrototypeOf(alternate, {
  get prototype() {
    if (this !== alternate) throw 1;
    reads++;
    if (reads === 1) throw marker;
    if (reads === 2) return Reflect.construct(C, [12], alternate);
    return 7;
  },
});
try {
  Reflect.construct(C, [], alternate);
  throw 2;
} catch (e) {
  if (e !== marker || entered !== 0) throw 3;
}
const outer = Reflect.construct(C, [34], alternate);
const inner = Reflect.getPrototypeOf(outer);
if (
  reads !== 3 || entered !== 2
  || Reflect.getPrototypeOf(inner) !== Object.prototype
) throw 4;
inner.value * 100 + outer.value;
