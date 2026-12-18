function f(xs) {
  a: for (const x of xs) {
    try {
      for (let y in x) {
        if (y) continue a;
        if (x) break a;
        return y;
      }
      return x;
    } finally {
      if (!x) break a;
    }
  }
  return 0;
}
