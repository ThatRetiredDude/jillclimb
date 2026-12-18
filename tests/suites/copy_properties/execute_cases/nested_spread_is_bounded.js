let n = 520;
const o = {
  get p() {
    if (n) {
      n = n - 1;
      return { ...o }.p + 1;
    }
    return 0;
  },
};
let x = 0;
try {
  x = ({ ...o }).p;
} catch (e) {
  x = -1;
}
x;
