it.return = it.next;
it.next = 1;
try {
  for (const x of it);
} catch {}
it.return().value.index;
