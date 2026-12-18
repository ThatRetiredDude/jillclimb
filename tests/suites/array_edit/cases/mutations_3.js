let a = [, 2, , 4];
a.reverse();
a[0] === 4 && !(1 in a) && a[2] === 2 && !(3 in a);
