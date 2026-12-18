var f = new Intl.RelativeTimeFormat("en-u-nu-mathbold", {
  style: "narrow",
  numeric: "auto",
});
var g = new Intl.RelativeTimeFormat("de-CH-u-nu-thai", { numeric: "auto" });
var h = new Intl.RelativeTimeFormat("sh-u-nu-thai");
var aliases = [f, f.format, g, h];
