(() => {
  let errors = 0;
  try {
    saved.late;
  } catch (e) {
    if (e instanceof ReferenceError) errors++;
  }
  try {
    saved.read();
  } catch (e) {
    if (e instanceof ReferenceError) errors++;
  }
  return errors === 2 && "late" in saved && "early" in saved
    && saved.early === undefined;
})();
