let init, body, update;
for (let i = (init = () => i, 1); i < 2; update = () => i, ++i) {
  body = () => i;
  i = 9;
}
100 * init() + 10 * body() + update();
