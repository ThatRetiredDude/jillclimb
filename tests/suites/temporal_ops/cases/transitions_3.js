const t = Temporal.ZonedDateTime.from("2024-11-03T01:00-05:00[US/Eastern]");
t.subtract("PT0S").equals(t) && t.subtract("PT1H").offset === "-04:00";
