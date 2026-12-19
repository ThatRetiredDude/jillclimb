(() => {
  // Each distinct callback loses its last reservation before the script yields.
  for (let i = 0; i < 128; i++) {
    host(() => i);
    if (!host(null) || host(null)) return false;
  }

  const callback = () => host(null) ? 0 : 42;
  host(callback);
  host(callback);
  return host(null) && host() === callback;
})();
