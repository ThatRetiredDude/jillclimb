let a = {};
let o = {
  set p(v) {
    throw v;
  },
};
try {
  o.p = a;
  false;
} catch (e) {
  e === a;
}
