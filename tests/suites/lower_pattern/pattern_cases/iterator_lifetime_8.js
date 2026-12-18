it.return = 1;
try {
  let [{ x = missing }] = it;
} catch (e) {
  e.name === "ReferenceError" ? 1 : 0;
}
