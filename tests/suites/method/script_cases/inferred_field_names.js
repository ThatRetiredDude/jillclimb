let k = Symbol("inner");
let n = 0;
class Outer {
  static [k] = class {
    static seen = this.name;
  };
  static [++n] = (function() {});
  static [++n] = class Named {};
  static [++n] = (function Explicit() {});
  static [++n] = () => 4;
}
n === 4 && Outer[k].seen === "[inner]" && Outer[k].name === "[inner]"
  && Outer[1].name === "1" && Outer[2].name === "Named"
  && Outer[3].name === "Explicit" && Outer[4].name === "4" && Outer[4]() === 4;
