"use strict";
let f = n => n ? (null ?? f?.(n - 1)) : 7;
f(128);
