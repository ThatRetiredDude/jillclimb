A: for (const x of it) {
  it.return = it.next;
  if (x.index === 0) continue A;
  break A;
}
it.next().value.index;
