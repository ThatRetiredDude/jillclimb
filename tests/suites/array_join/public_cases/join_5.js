let mark = {};
let read = false;
let x = {
  length: 2,
  get 0() {
    throw mark;
  },
  get 1() {
    read = true;
  },
};
try {
  Array.prototype.join.call(x);
  false;
} catch (e) {
  e === mark && !read;
}
