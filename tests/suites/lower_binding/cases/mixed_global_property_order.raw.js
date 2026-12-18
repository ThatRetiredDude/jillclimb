
        var first;
        function ordinary(){return 0}
        {function last(){return 1}}
        if(false) function added(){}
        {function ordinary(){return 2}}
        switch(1){case 1: function more(){return 3}}
        if(false){var \u006cast}
        let keys=Object.keys(globalThis), n=keys.length;
        keys[n-5]==='added' && keys[n-4]==='more' &&
        keys[n-3]==='ordinary' && keys[n-2]==='first' && keys[n-1]==='last' &&
        last()===1 && ordinary()===2 && more()===3 && added===undefined
    