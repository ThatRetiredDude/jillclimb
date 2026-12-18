try {
  let [{ absent: { x } }] = it;
} catch {}
it.next().value.index;
