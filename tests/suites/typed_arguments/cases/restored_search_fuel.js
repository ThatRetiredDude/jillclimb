const a = new Uint8Array(1024);
const from = {
  valueOf() {
    a[0] = 7;
    return 0;
  },
};
function search(n) {
  try {
    return a.includes(n, from);
  } catch (e) {
    return -1;
  }
}
