(module
            (import "" "" (func $host (param i32) (result i32)))
            (global $g (export "g") (mut i32) (i32.const 7))
            (func (export "entry") (call $a))
            (func (export "nested") i32.const 98 global.set $g)
            (func $a (call $b))
            (func $b (call $c))
            (tag $e (export "tag") (param i32))
            (func $c (block (block (block (block
                try (result i32)
                    (call $host (i32.const 33))
                catch $e
                end
                global.set $g))))))
