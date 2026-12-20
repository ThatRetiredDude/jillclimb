function parseRow() {
  const error = new Error("invalid row");
  Object.defineProperty(error, "stack", {
    get() {
      throw 1;
    },
  });
  throw error;
}

function readRows() {
  [0].forEach(parseRow);
}

try {
  readRows();
} catch {}
async function* rejected() {
  parseRow();
}
rejected().next();
Object.defineProperty(parseRow, "name", {
  get() {
    throw 2;
  },
});
readRows();
