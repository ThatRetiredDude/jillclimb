const v = {
  toLocaleString() {
    return arguments.length;
  },
};
typeof Intl === "undefined" && [v].toLocaleString("en", {}) === "2"
  && (2000n).toLocaleString("en") === "2,000"
  && (2000).toLocaleString("en") === "2,000";
