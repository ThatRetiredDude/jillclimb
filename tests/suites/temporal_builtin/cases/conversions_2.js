const a = z.withTimeZone("UTC").withCalendar("gregory");
a.calendarId === "gregory" && a.day === 1 && a.toPlainTime().nanosecond === 1
  && a.toPlainDateTime().era === "ce";
