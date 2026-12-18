it.return = it.next;
let n = 0;
A: for (let i = 0; i < 2; ++i)
  for (const x of it) {
    try {
      n += x.index;
      continue A;
    } finally {
      n++;
    }
  }
n;
