const loc = new Intl.Locale("en-u-ca-true-co-hc-kn-nu");
loc.getCalendars()[0] === "" && loc.getCalendars().length === 1
  && loc.getCollations()[0] === "" && loc.getHourCycles()[0] === ""
  && loc.getNumberingSystems()[0] === "" && Reflect.get(loc, "numeric");
