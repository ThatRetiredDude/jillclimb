let bad = 0;
for (const target of [null, i]) {
  try {
    w.next.call(target);
  } catch (e) {
    if (e instanceof TypeError) ++bad;
  }
}
for (const name of ["next", "throw", "return"]) {
  w[name]().catch(e => {
    trace += e instanceof TypeError ? name : "?";
  });
}
bad === 2 && trace === "ntr";
