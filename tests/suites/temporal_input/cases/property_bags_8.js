const z = d.toZonedDateTime({ timeZone: "+01:00", plainTime: { hour: 8 } });
z.hour === 8 && z.withPlainTime().hour === 0
  && d.toZonedDateTime(z).offset === "+01:00";
