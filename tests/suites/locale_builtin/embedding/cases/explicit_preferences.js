const loc = new Intl.Locale(
  "ar-EG-u-ca-islamicc-co-phonebk-fw-fri-hc-h11-nu-thai",
);
Object.defineProperty(loc, "calendar", {
  get: function() {
    throw 7;
  },
});
const list = loc.getCalendars();
list[0] = "changed";
const week = loc.getWeekInfo();
week.weekend[0] = 99;
const fresh = loc.getWeekInfo();
loc.getCalendars()[0] === "islamic-civil" && list !== loc.getCalendars()
  && loc.getCollations()[0] === "phonebk"
  && loc.getHourCycles()[0] === "h11" && loc.getNumberingSystems()[0] === "thai"
  && loc.getTextInfo().direction === "rtl"
  && loc.getTimeZones()[0] === "Africa/Cairo"
  && fresh.firstDay === 5 && fresh.weekend[0] === 5 && fresh.weekend[1] === 6
  && fresh.weekend.length === 2 && Object.keys(fresh).length === 2;
