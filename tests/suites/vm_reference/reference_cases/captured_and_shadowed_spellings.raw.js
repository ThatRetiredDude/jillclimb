let value\u{10400} = 3;
        function read(value\u{10400}) {
            let value\u{10401} = 9;
            const captured = () => value\u{10400};
            {
                let value\u{10400} = 7;
                value\u{10401} += captured();
                if (value\u{10400} !== 7) return false;
            }
            try { typeof value\u{10400}; let value\u{10400}; return false; }
            catch (e) { return e instanceof ReferenceError && value\u{10401} === 14; }
        }
        read(5) && value\u{10400} === 3