function parseRow() {
  throw new Error("invalid row");
}
function readRows() {
  try {
    parseRow();
  } catch (err) {
    throw err;
  }
}
readRows();
