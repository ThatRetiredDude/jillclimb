(function() {
  let arrow;
  return function() {
    return arrow ??= () => this;
  };
})();
