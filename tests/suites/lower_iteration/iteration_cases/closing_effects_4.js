let n = 0;
it.return = 1;
for (const x of it) {
  it.next = null;
  n++;
}
n;
