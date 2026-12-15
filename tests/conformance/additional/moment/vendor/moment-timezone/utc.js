"use strict";
var helpers = require("../helpers/helpers");
exports["UTC"] = {
    "guess:by:offset" : helpers.makeTestGuess("UTC", { offset: true }),
    "guess:by:abbr" : helpers.makeTestGuess("UTC", { abbr: true }),
    "2001" : helpers.makeTestYear("UTC", [
        ["2001-01-01T00:00:00+00:00", "00:00:00", "UTC", 0]
    ])
};
