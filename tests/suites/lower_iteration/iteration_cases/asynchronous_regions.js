async function f(xs) {
  for await (const x of xs) {
    if (x) break;
    return x;
  }
}
