const key = Symbol(), a = [];
a[key] = -1;
for (let i = 0; i < 8192; ++i) {
  if (i === 2048) {
    delete a[100];
    a[100] = { value: 9 };
    a[Symbol()] = true;
  }
  a.push({ value: i });
}
delete a[1234];
delete a[7777];
a[7777] = a[100];
for (let i = 0; i < a.length; ++i) {
  if (i === 1234) {
    if (i in a) throw 1;
  } else if (a[i].value !== (i === 100 || i === 7777 ? 9 : i)) throw 2;
}
a[key] === -1 && a[100] === a[7777] && a.push === Array.prototype.push;
