(function() {
  const rx = /\1/;
  Object.defineProperty(rx, "flags", { value: "u" });
  rx.lastIndex = 5;
  let saved;
  return function() {
    try {
      rx[Symbol.matchAll]("");
    } catch (e) {
      const other = {};
      e.marker = 1;
      if (
        other === e || other.marker !== undefined || rx.lastIndex !== 5
        || Object.getPrototypeOf(e) !== SyntaxError.prototype
        || e.message !== "invalid backreference"
      ) return false;
      if (
        saved
        && (saved === e || saved.marker !== 1 || saved.message !== e.message)
      )
        return false;
      saved = e;
      return true;
    }
    return false;
  };
})();
