it.next = 1;
try {
  let [x] = it;
} catch {}
it.return().value.index;
