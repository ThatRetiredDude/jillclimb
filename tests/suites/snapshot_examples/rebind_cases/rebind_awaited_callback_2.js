async function* g() {
  try {
    const n = f(await 3);
    f(await n);
  } catch (e) {
    return 99;
  }
}
g().next();
