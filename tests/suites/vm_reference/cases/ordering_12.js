let a = {};
let o = {
  get p() {
    throw a;
  },
};
try {
  o.p;
  false;
} catch (e) {
  e === a;
}
