let n = 0;
A: for (let i = 0; i < 4; ++i) {
  try {
    switch (i) {
      case 1:
        continue A;
      case 2:
        break A;
    }
    n += 10;
  } finally {
    n += i;
  }
}
n;
