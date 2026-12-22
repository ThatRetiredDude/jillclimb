// Retain a keyed collection across a checkpoint and look up its key again.
(() => {
  const keys = new Set();
  return (key, insert) => {
    if (insert) keys.add(key);
    return keys.has(key);
  };
})();
