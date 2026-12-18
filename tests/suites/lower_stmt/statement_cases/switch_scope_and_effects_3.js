let n = 0;
switch (2) {
  case ++n:
    break;
  default:
    n += 100;
  case ++n:
    n *= 10;
  case ++n:
    n += 3;
}
n;
