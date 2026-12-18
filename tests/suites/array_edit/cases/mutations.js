let a = [1, 2, , 4];
a.copyWithin(1, 0) === a
  && a[0] === 1 && a[1] === 1 && a[2] === 2 && !(3 in a)
  && a.copyWithin(0, -2) === a && a[0] === 2 && !(1 in a);
