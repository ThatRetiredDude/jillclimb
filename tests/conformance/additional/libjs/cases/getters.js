(() => {
  let reads = 0, keys = "";
  const proxy = new Proxy([123], {
    getOwnPropertyDescriptor(t, k) {
      ++reads;
      return Object.getOwnPropertyDescriptor(t, k);
    },
  });
  for (const k in proxy) keys += k;
  return reads > 0 && keys === "0";
})();
