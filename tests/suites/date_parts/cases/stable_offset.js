var t = 717555600000;
var options = {
  timeZone: "Europe/Lisbon",
  timeZoneName: "long",
  hourCycle: "h23",
  hour: "numeric",
};
var f = Intl.DateTimeFormat("en", options);
options.timeZoneName = "longOffset";
var n = Intl.DateTimeFormat("en-u-nu-arab", options);
f.formatToParts(t - 1)[2].value === "Western European Summer Time"
  && f.formatToParts(t)[2].value === "Central European Standard Time"
  && n.formatToParts(t - 1)[2].value === "GMT+٠١:٠٠"
  && n.formatToParts(t)[2].value === "GMT+٠١:٠٠";
