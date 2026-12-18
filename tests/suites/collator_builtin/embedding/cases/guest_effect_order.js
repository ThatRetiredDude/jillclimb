let seen = "";
const left = {
  toString() {
    seen += "L";
    return "10";
  },
};
const right = {
  toString() {
    seen += "R";
    return "2";
  },
};
const tags = {
  get length() {
    seen += "l";
    return 1;
  },
  get 0() {
    seen += "t";
    return "en";
  },
};
const settings = Object.create({
  get usage() {
    seen += "u";
    this.number = 1;
    return "sort";
  },
  get localeMatcher() {
    seen += "m";
    return "lookup";
  },
  get collation() {
    seen += "c";
    return "standard";
  },
  get numeric() {
    seen += "n";
    return this.number;
  },
  get caseFirst() {
    seen += "k";
    return {
      toString() {
        seen += "f";
        return "upper";
      },
    };
  },
  get sensitivity() {
    seen += "s";
    return "variant";
  },
  get ignorePunctuation() {
    seen += "p";
    return false;
  },
});
String.prototype.localeCompare.call(left, right, tags, settings) > 0
  && seen === "LRltumcnkfsp" && settings.number === 1;
