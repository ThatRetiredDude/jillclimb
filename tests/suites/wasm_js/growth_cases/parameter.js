let calls = 0;
const arg = {
  valueOf() {
    calls++;
    return 42;
  },
};
let refused = false;
try {
  x.id(arg);
} catch (error) {
  refused = error === null;
}
refused && calls === 0 && x.id(arg) === 42 && calls === 1;
