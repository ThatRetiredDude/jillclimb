let h = [8];
for (let i = 0; i < 64; i++) h = Iterator.concat(h);
try {
  h.next().value === 8 && h.next().done;
} catch (e) {
  false;
}
