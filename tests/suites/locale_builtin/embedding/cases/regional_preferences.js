const island = new Intl.Locale("en-SJ-u-rg-uszzzz");
const sub = new Intl.Locale("en-u-sd-gbsct");
const unknown = new Intl.Locale("zzzzz-Qaaa-ZZ");
const dir = unknown.getTextInfo();
const normal = new Intl.Locale("fr-CA");
island.getTimeZones()[0] === "Arctic/Longyearbyen"
  && island.getHourCycles()[0] === "h12" && island.getWeekInfo().firstDay === 7
  && sub.getTimeZones() === undefined && sub.getWeekInfo().firstDay === 1
  && unknown.getTimeZones().length === 0 && dir.direction === undefined
  && Object.prototype.hasOwnProperty.call(dir, "direction")
  && normal.getCalendars()[0] === "gregory"
  && normal.getNumberingSystems()[0] === "latn"
  && normal.getHourCycles()[0] === "h23"
  && normal.getTextInfo().direction === "ltr";
