let s = 0; const o = {get a(){s = 1; throw 7}, get b(){s = 2}};
         try { let t = {...o}; } catch(e){s = s*10 + e}; s === 17