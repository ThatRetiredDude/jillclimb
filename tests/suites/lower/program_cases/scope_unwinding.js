outer: for (let i = 1; i;) {
  switch (i) {
    case 0:
      continue outer;
    default:
      const i = 2;
      break outer;
  }
}
