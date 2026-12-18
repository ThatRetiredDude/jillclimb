
        const token = 'th\\u{69}s';
        const text = '/* secret π🪻\ud800 */ [' + token + '] = []';
        try { eval(text); false }
        catch (e) {
            e instanceof SyntaxError &&
            e.message === "escape sequence in reserved word '" + token + "'"
        }