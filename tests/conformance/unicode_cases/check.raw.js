];
            for (let i = 1; i <= 5; i++) {
                const s = c[i];
                if (s.normalize('NFC') !== c[i <= 3 ? 2 : 4] ||
                    s.normalize('NFD') !== c[i <= 3 ? 3 : 5] ||
                    s.normalize('NFKC') !== c[4] ||
                    s.normalize('NFKD') !== c[5]) throw new Error();
            }