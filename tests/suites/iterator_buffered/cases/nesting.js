let h = [8, 9].values();
for (let i = 0; i < 64; i++) h = i % 2 ? h.chunks(1) : h.windows(1);
try {
  let a = h.next().value, b = h.next().value;
  for (let i = 0; i < 64; i++) {
    a = a[0];
    b = b[0];
  }
  a === 8 && b === 9 && h.return().done && h.next().done;
} catch (err) {
  false;
}
