const reader = create(), writer = create(), proto = Object.getPrototypeOf;
const format = writer.Intl.DateTimeFormat.prototype.formatRangeToParts;
const dt = new Intl.DateTimeFormat("en", { hour: "numeric", timeZone: "UTC" });
let trace = "";
const start = {
  valueOf() {
    const data = reader.JSON.parse("[1.00]", function(k, v, c) {
      if (proto(c) !== reader.Object.prototype) throw 1;
      if (proto(this) !== (k ? reader.Array : reader.Object).prototype) throw 2;
      trace += k || "root";
      return k ? JSON.rawJSON(c.source) : v;
    });
    trace += writer.JSON.stringify(data, function(k, v) {
      if (!k && proto(this) !== writer.Object.prototype) throw 3;
      return v;
    });
    return 0;
  },
};
const end = {
  valueOf() {
    trace += "end";
    return 3600000;
  },
};
const parts = format.call(dt, start, end);
trace === "0root[1.00]end" && proto(parts) === writer.Array.prototype
  && parts.some(p => p.source === "startRange")
  && parts.some(p => p.source === "endRange")
  && parts.every(p => proto(p) === writer.Object.prototype);
