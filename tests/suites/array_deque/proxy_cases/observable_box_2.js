let box, val, bad = false;
Object.defineProperty(String.prototype, "2", {
  set(v) {
    box = this;
    val = v;
  },
});
try {
  Array.prototype.unshift.call("ab", 4, 5);
} catch (e) {
  bad = e instanceof TypeError;
}
bad && val === "a" && box[3] === "b" && box[0] === "a" && box.length === 2;
