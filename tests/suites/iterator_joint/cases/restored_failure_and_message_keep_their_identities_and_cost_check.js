let actual;
try {
  lazy.next();
} catch (e) {
  actual = e;
}
actual instanceof original && old === ref && actual !== ref && n === 1
  && ref.message === "Invalid is not a valid zip mode"
  && actual.message === "Symbol(Symbol.isConcatSpreadable) is not an object"
  && lazy.next().done;
