let n = 0, r = {};
r[Symbol.dispose] = () => n++;
try {
  for (using x = r, y = missing;;) break;
} catch (e) {
  e.name === "ReferenceError" ? n : 0;
}
