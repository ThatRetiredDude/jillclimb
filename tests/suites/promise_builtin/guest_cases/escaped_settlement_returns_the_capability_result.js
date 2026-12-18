let yes, no;
const resolved = {}, rejected = {};
function C(executor) {
  executor(() => resolved, () => rejected);
}
C.resolve = () => ({
  then(a, b) {
    yes = a;
    no = b;
  },
});
Promise.any.call(C, [0]);
const a = no(1);
Promise.allSettled.call(C, [0]);
const b = yes(2);
Promise.allSettled.call(C, [0]);
const c = no(3);
a === rejected && b === resolved && c === resolved && yes(4) === undefined;
