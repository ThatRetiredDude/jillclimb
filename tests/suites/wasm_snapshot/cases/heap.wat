(module
  (type $node
    (struct
      (field (mut (ref null $node))) (field (mut i32))))
  (type $array (array (mut (ref null $node))))
  (tag $error (param (ref $node)))
  (global $nodes (mut (ref null $array))
    (ref.null $array))
  (global $ext (mut externref)
    (ref.null extern))
  (global $err (mut exnref)
    (ref.null exn))
  (func (export "seed")
    (local $n (ref null $node))
    (local.set $n
      (struct.new $node
        (ref.null $node)
        (i32.const 7)))
    (struct.set $node 0
      (local.get $n)
      (local.get $n))
    (global.set $nodes
      (array.new $array
        (local.get $n)
        (i32.const 2)))
    (global.set $ext
      (extern.convert_any
        (local.get $n)))
    (global.set $err
      (block $h (result exnref)
        (try_table (catch_all_ref $h)
          (throw $error
            (ref.as_non_null
              (local.get $n))))
        unreachable)))
  (func (export "read") (result i32 i32 i32 i32)
    (local $n (ref null $node))
    (local.set $n
      (block $h (result (ref $node))
        (try_table (catch $error $h)
          (throw_ref
            (global.get $err)))
        unreachable))
    (ref.eq
      (local.get $n)
      (struct.get $node 0
        (local.get $n)))
    (ref.eq
      (local.get $n)
      (array.get $array
        (global.get $nodes)
        (i32.const 1)))
    (ref.eq
      (local.get $n)
      (ref.cast (ref $node)
        (any.convert_extern
          (global.get $ext))))
    (struct.get $node 1
      (local.get $n)))
  (func (export "write") (param i32)
    (struct.set $node 1
      (array.get $array
        (global.get $nodes)
        (i32.const 0))
      (local.get 0))))
