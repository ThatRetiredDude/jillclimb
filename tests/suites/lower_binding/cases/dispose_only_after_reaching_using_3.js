let sum = 0;
for (let i = 0; i < 3; ++i) {
  if (i === 1) continue;
  using x = {
    [Symbol.dispose]() {
      sum += i + 1;
    },
  };
  using y = null;
}
sum === 4;
