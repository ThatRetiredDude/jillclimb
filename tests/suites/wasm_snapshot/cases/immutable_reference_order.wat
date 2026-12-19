(module
  (tag $wrap (param exnref))
  (global $last (mut exnref)
    (ref.null exn))
  (func (export "wrap")
    (global.set $last
      (block $h (result exnref)
        (try_table (catch_all_ref $h)
          (throw $wrap
            (global.get $last)))
        unreachable)))
  (func $previous (param exnref) (result exnref)
    (block $h (result exnref)
      (try_table (catch $wrap $h)
        (throw_ref
          (local.get 0)))
      unreachable))
  (func (export "read") (result i32)
    (ref.is_null
      (call $previous
        (call $previous
          (global.get $last))))))
