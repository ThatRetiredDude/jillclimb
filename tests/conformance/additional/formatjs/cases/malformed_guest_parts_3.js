var standard = { formatToParts: () => [{ type: "percentSign", value: "%" }] };
var compact = {
  formatToParts: () => [
    { type: "integer", value: "0" },
    { type: "percentSign", value: "%" },
  ],
};
