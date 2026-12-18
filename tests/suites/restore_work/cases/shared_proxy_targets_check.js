new proxies[0]().value === 42 && proxies[1]() === 7
  && (() => {
    try {
      new proxies[1]();
    } catch (e) {
      return e instanceof TypeError;
    }
  })();
