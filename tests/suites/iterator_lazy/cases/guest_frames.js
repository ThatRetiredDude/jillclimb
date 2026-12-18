let it = [1].values();
for (let n = 0; n < 80; n++) it = it.map(x => x + 1);
try {
  it.next().value === 81 && it.return().done;
} catch (e) {
  false;
}
