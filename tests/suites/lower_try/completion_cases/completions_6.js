try {
  try {
    throw 1;
  } catch {
    throw 2;
  } finally {
    3;
  }
} catch {
  4;
}
