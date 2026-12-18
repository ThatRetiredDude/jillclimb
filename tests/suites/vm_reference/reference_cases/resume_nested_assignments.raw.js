'use strict';
         let trace = '', total = 1, inner = 0;
         Object.defineProperty(globalThis, 'item', {
             configurable: true,
             get() { trace += 'G'; return null; },
             set() { throw 'stale'; }
         });
         function* update() {
             for (let i = 0; i < 3; ++i) {
                 try {
                     if (i === 1) continue;
                     total += (item ??= (inner = yield i));
                 } finally { trace += i; }
             }
             return total;
         }
         const it = update(), paused = it.next();
         !paused.done && paused.value === 0 && trace === 'G' && inner === 0