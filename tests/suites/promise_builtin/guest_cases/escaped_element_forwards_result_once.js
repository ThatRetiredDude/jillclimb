let saved, count = 0, rejected = 0;
function C(e) {
  e(xs => {
    count++;
    if (saved(2) !== undefined) throw 7;
    return xs[0];
  }, n => {
    rejected = n;
  });
}
C.resolve = () => ({
  then: yes => {
    saved = yes;
  },
});
C.all = Promise.all;
C.all([0]);
const answer = saved(9);
const again = saved(8);
answer === 9 && again === undefined && count === 1 && rejected === 0;
