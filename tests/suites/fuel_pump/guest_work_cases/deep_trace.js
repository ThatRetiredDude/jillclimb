const rows = [100].values();
rows.return = function cleanup() {
  throw 1;
};
Array.from(rows, dive);
