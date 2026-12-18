var options = { minimumFractionDigits: 100 };
var show = [
  new Intl.NumberFormat("en", options).format,
  new Intl.NumberFormat("en-u-nu-mathbold", options).format,
];
