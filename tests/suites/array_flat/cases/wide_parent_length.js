const marker = {};
const source = {
  length: 4294967297.5,
  0: [42],
  get 1() {
    throw marker;
  },
};
let seen;
try {
  Array.prototype.flat.call(source);
} catch (e) {
  seen = e;
}
seen === marker;
