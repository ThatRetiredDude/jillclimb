function* events(privateValue) {
  const value = 0;
  try {
    for (;;) {
      try {
        const value = privateValue;
        (class { #field; [yield "paused"]() {} });
      } catch {}
    }
  } finally {
    return value;
  }
}
