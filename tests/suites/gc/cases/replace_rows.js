function replaceRows(owner) {
  const rows = new Array(8);
  const count = 16000;
  for (let i = 0; i < count; ++i) {
    rows[i % rows.length] = { owner, i };
  }
  for (let i = 0; i < rows.length; ++i) {
    if (rows[i].owner !== owner || rows[i].i !== count - rows.length + i) {
      throw new Error("lost row");
    }
  }
  return owner;
}
replaceRows;
