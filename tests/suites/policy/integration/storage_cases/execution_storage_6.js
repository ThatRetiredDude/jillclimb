let m = new Map();
m.set(m, 9);
try {
  m.getOrInsertComputed(m, "x".repeat(32768));
  false;
} catch (e) {
  e instanceof TypeError && e.message.includes("callback must be a function")
    && e.message.length < 128 && m.size === 1 && m.get(m) === 9;
}
