var previous = date.getTime();
date.setTime(1730615400000);
saved.d === date && saved.f === fmt.format
  && fmt.resolvedOptions().timeZone === "US/Eastern"
  && saved.f(saved.d) === "01:30 GMT-05:00"
  && fmt.formatRange(previous, date) === "01:30 GMT-04:00";
