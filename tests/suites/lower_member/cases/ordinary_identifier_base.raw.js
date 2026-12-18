
        let n = 0;
        let fn = function() { 'use strict'; return this; };
        const o = { fn };
        Object.defineProperty(globalThis, 'g', { get() { ++n; return fn; } });
        o.fn() === o && (fn)() === undefined && g?.() === undefined && n === 1;
    