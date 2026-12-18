let box, val, bad = false;
Object.defineProperty(String.prototype, "3", {
  set(v) {
    box = this;
    val = v;
  },
});
try {
  Array.prototype.push.call("ab", 4, 5);
} catch (e) {
  bad = e instanceof TypeError;
}
bad && val === 5 && box[2] === 4 && box.valueOf() === "ab" && box.length === 2;
