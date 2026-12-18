let closes = 0, x = 0;
        const it = { [Symbol.iterator]() { return this; },
            next() { return 1n }, return() { ++closes; return null } };
        try { [x] = it; throw 1 }
        catch(e) {
            if (!(e instanceof TypeError) || closes !== 0 || x !== 0 ||
                e.message !== "destructuring: iterator and its results must be objects") throw e;
        }
        it.next = () => ({value: 7});
        try { [x] = it; throw 2 }
        catch(e) {
            if (!(e instanceof TypeError) || closes !== 1 || x !== 7 ||
                e.message !== "destructuring: iterator and its results must be objects") throw e;
        }
        const marker = {}, obj = {set p(_) { throw marker }};
        try { [obj.p] = it; throw 3 }
        catch(e) { if (e !== marker) throw e }
        try { for (x of it) break; throw 4 }
        catch(e) {
            if (!(e instanceof TypeError) ||
                e.message !== "iterator.return(): expected an object") throw e;
        }
        closes