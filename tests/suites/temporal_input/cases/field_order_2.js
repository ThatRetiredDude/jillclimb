log = "";
Temporal.ZonedDateTime.from(z, {
  get disambiguation() {
    log += "d";
  },
  get offset() {
    log += "o";
  },
  get overflow() {
    log += "v";
  },
}).equals(z) && log === "dov";
