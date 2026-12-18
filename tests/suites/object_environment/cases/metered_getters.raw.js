let n=160, target={ y: 1 }, o={x:1,get [Symbol.unscopables](){
            if (--n) with(o) x;
            else with(target) y += 2;
        }};
        try {with(o) x===1 && n===0 && target.y===3} catch(e){false}