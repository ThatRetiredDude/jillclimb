(async () => {
  try {
    return f(await 3);
  } catch (e) {
    return 99;
  }
})().then(f);
