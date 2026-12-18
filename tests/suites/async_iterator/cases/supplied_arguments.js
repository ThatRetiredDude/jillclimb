let w, count = 0, getters = 0;
function f() {
  if (this === i) count = count * 10 + arguments.length;
  return {};
}
let i = {
  get next() {
    getters++;
    return f;
  },
  get throw() {
    getters++;
    return f;
  },
  get return() {
    getters++;
    return f;
  },
};
