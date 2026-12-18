let n = 0;
A: for (let i = 0; i < 4; ++i)
  for (let k = 0; k < 3; ++k) {
    switch (k) {
      case 1:
        continue A;
      default:
        n++;
    }
  }
n;
