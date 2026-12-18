"use strict";
globalThis.make = f => Reflect.apply(f, null, ["return import(\"dep\")"]);
