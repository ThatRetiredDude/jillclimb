export function next() {
  if (++steps > 4) throw 1;
  return { value: 7 };
}
export { close as return };
const reason = {}, some = Iterator.prototype.some;
let received, calls = 0, steps = 0;
fails(() => some.call(ns, () => true), ReferenceError);
try {
  some.call(ns, () => {
    throw reason;
  });
} catch (e) {
  received = e;
}
if (received !== reason) throw 2;
let close = function() {
  if (this !== ns) throw 3;
  calls++;
  return {};
};
if (!some.call(ns, v => v === 7) || calls !== 1) throw 4;
close = 0;
fails(() => some.call(ns, () => true), TypeError);
if (steps !== 4 || calls !== 1) throw 5;
