
        "use strict";
        \u{20000} = 3; \u{211ff} = 5;
        const d = Object.getOwnPropertyDescriptor(globalThis, "\u{20900}");
        d.value === undefined && d.writable && d.enumerable && !d.configurable &&
            globalThis["\u{20000}"]===3 && globalThis["\u{211ff}"]===5
        