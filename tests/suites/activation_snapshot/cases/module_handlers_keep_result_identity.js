const id = started++;
try {
  try {
    throw tokens[id];
  } catch (reason) {
    reads[id] = () => reason;
    await 0;
    throw reason;
  } finally {
    order += id;
    await 0;
  }
} catch (reason) {
  order += id;
  if (reason !== tokens[id]) throw 0;
  if (id) throw reason;
  reason = tokens[1];
  reads[2] = () => reason;
}
