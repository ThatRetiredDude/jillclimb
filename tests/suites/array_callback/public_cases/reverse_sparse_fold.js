const a = new Array(1000000);
a[800000] = 1;
a[600000] = 2;
a[300000] = 9;
a[0] = 4;
a.reduceRight((acc, x, i) => {
  if (i === 600000) {
    delete a[300000];
    a[100000] = 3;
  }
  return 10 * acc + x;
}) === 1234;
