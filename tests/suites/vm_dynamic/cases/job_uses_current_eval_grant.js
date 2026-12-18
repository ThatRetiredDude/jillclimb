var answer = 0;
Promise.resolve().then(() => {
  try {
    answer = eval("21 * 2");
  } catch (e) {
    answer = -1;
  }
}).catch(() => {
  answer = -2;
});
answer;
