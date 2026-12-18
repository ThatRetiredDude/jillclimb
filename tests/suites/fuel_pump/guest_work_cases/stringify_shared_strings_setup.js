let reads = 0;
const word = "a".repeat(255) + "💡\n";
const values = Array(128).fill(word);
Object.defineProperty(values, 0, {
  get() {
    ++reads;
    return word;
  },
});
