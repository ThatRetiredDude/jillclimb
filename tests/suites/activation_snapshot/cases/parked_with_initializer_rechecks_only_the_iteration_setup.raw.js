
        const object = { x: 2 };
        function* run() {
            var x = 1;
            with (object) for (var x = (yield 9) in { key: true }) yield x;
            return x;
        }
        const g = run();
        g.next().value === 9