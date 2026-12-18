const a = new Array(8192);
let i = 0;
while (i < a.length) {
  a[(i * 787) % 8192] = i;
  i++;
}
