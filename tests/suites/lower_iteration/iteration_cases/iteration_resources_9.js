item[Symbol.dispose] = () => {
  log = 2;
  throw 6;
};
it.return = () => {
  log = log * 10 + 3;
  throw 1;
};
try {
  for (using x of it) throw 7;
} catch (e) {
  log * 100 + e.error * 10 + e.suppressed;
}
