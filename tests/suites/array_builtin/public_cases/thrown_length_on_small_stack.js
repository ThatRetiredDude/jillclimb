let caught;
let receiver = {
  get length() {
    throw 4;
  },
};
try {
  Array.prototype.unshift.call(receiver, 4);
} catch (reason) {
  caught = reason;
}
caught === 4;
