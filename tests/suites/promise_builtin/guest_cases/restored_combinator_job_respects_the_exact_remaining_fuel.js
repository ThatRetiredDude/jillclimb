let seen = 0;
Promise.resolve().then(() => {
  try {
    Promise.all([8]).then(values => {
      seen += values[0];
    });
    seen = 1;
  } catch (e) {
    seen = -1;
  }
});
seen;
