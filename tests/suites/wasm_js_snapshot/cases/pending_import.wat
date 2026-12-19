(module
  (import "" "request" (func $request (result externref)))
  (global $pending (mut externref)
    (ref.null extern))
  (func (export "start")
    (global.set $pending
      (call $request)))
  (func (export "current") (result externref)
    (global.get $pending)))
