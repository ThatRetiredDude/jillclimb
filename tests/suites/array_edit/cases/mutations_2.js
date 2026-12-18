let a = [1, , , 4, 5];
let item = {};
a.fill(item, -4, -1) === a && a[1] === item && a[3] === item && a[4] === 5
  && a.reverse() === a && a[0] === 5 && a[4] === 1 && a[2] === item;
