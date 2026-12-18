
        let n=0;
        try {
            using x={ [Symbol.dispose](){ while(n<100) ++n; } };
        } catch { n=101; } finally { n++; }
        n