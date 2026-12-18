let o = {
  toString: function() {
    return undefined;
  },
};
[o, null, 19n].join("/") === "undefined//19";
