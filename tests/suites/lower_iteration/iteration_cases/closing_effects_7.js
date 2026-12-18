it.return = it.next;
try {
  for (const { absent: { x } } of it);
} catch {}
it.next().value.index;
