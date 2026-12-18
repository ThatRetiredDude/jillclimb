let seen = 0;
function C(e) {
  this.tag = 7;
  e(n => {
    seen = n;
  }, n => {
    seen = -n;
  });
}
const p = Promise.resolve(18);
const ctor = {};
ctor[Symbol.species] = C;
p.constructor = ctor;
const child = p.then(n => {
  throw n;
});
child.tag === 7 && seen === 0;
