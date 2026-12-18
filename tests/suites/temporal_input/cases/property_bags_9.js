const fold = Temporal.ZonedDateTime.from("2024-11-03T01:00-05:00[US/Eastern]");
fold.with({ minute: 15 }).offset === "-05:00"
  && fold.withPlainTime("01:15").offset === "-04:00";
