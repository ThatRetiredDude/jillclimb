let n = 0, r = {};
r[Symbol.dispose] = () => n++;
try {
  for (using x = r; n < 2; x = null) { n++; }
} catch (e) {
  e.name === "TypeError" ? n : 0;
}
