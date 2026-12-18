item[Symbol.dispose] = () => {
  throw 4;
};
try {
  for (using x of it) continue;
} catch (e) {
  log * 10 + e;
}
