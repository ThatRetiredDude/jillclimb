const p = String.prototype, marker = {};
let order = "", failures = 0;
const subject = {
  toString() {
    order += "s";
    return "\"<&\ud800";
  },
};
const attribute = {
  toString() {
    order += "a";
    return "<\"\"&\udfff";
  },
};
const result = p.link.call(subject, attribute);
try {
  p.anchor.call(null, attribute);
} catch (e) {
  if (e instanceof TypeError) failures++;
}
try {
  p.fontsize.call({
    toString() {
      throw marker;
    },
  }, attribute);
} catch (e) {
  if (e === marker) failures++;
}
try {
  p.fontcolor.call(subject, Symbol());
} catch (e) {
  if (e instanceof TypeError) failures++;
}
failures === 3 && order === "sas"
  && result === "<a href=\"<&quot;&quot;&\udfff\">\"<&\ud800</a>"
  && "x".anchor() === "<a name=\"undefined\">x</a>"
  && p.fontsize.call(false, 42n) === "<font size=\"42\">false</font>"
  && p.fontcolor.call(7, null) === "<font color=\"null\">7</font>";
