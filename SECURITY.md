# Interpreter threat model

Assume an untrusted guest runs JavaScript or WebAssembly in the embedder's
process. Review the compilers, runtimes, shared libraries and interpreter
extensions, including the JavaScript/WebAssembly bridge.

The guest controls its own JavaScript and WebAssembly source code and
WebAssembly binaries, not the interpreter's source code or binaries.
Guest code can supply values and callbacks and shape the state the host
saves in an authentic snapshot.

Report paths by which a guest can:

* Access another realm or store, forge an identity, or exercise authority
  the host did not grant.
* Crash the host, corrupt state, or bypass the host's resource limits.
  Include guest-controlled work that can monopolize a thread between fuel
  waits, even if the interpreter charges for it later.
* Cause disproportionate work during save or restore. Snapshot processing
  must preserve guest fuel, not spend it.

Assume the embedder follows the documented API contracts, authenticates
snapshots, and bounds its own services. Shell and demo policy, output and
log quotas, and the cost of a host-selected import resolver are out of scope.
Use those programs as examples of reachability, but report an issue only if
it crosses an interpreter boundary or defeats an interpreter guarantee.
