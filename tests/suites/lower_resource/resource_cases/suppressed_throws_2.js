let r = {};
r[Symbol.dispose] = () => missing;
try {
  loop: {
    using x = r;
    break loop;
  }
} catch (e) {
  e.name === "ReferenceError" ? 3 : 0;
}
