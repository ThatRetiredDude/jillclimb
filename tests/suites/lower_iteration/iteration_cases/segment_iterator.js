let x = 4, s = 0;
for (const { index: i, segment: x } of new Intl.Segmenter().segment("abc")) {
  s = 10 * s + (i + 1);
}
s + x;
