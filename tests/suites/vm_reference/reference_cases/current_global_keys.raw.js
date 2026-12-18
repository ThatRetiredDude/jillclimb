var visits = 0;
        function read() { return prefix\u{10400}Tail; }
        Object.defineProperty(globalThis, 'prefix\u{10400}Tail', {
            configurable: true, get() { return this === globalThis ? ++visits : -1 }
        });
        globalThis.prefix\u{10401}Tail = 4;
        {
            let prefix\u{10400}Tail = 8;
            if (read() !== 1 || prefix\u{10400}Tail !== 8) throw 1;
        }
        delete globalThis.prefix\u{10400}Tail;
        if (typeof prefix\u{10400}Tail !== 'undefined') throw 2;
        globalThis.prefix\u{10400}Tail = 9;
        read() === 9 && prefix\u{10401}Tail === 4 && visits === 1