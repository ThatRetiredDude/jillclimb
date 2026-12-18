var d = Object.getOwnPropertyDescriptor(RegExp.prototype, "source");
d !== undefined && typeof d.get === "function"
  && typeof d.get.call === "function" && d.get.call(/x/) === "x";
