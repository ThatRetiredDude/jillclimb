let actual;
try {
  lazy.next();
} catch (e) {
  actual = e;
}
actual instanceof original && old === ref && actual !== ref && n === 1
  && ref.message === "invalid zip mode"
  && actual.message === "iterator requires an object"
  && lazy.next().done;
