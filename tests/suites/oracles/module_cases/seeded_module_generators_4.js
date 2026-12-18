export function* inner(n) {
  try {
    yield n;
  } finally {
    yield n + 1;
    log += "I";
  }
}
