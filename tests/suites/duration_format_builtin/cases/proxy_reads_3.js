try {
  f.format.call(new Proxy(f, {}), bag);
  false;
} catch (e) {
  e instanceof TypeError;
}
