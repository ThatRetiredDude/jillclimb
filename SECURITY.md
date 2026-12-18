# Interpreter threat model

An untrusted guest runs JavaScript or WebAssembly in the embedder's process. The
guest controls its source, WebAssembly binaries, values and callbacks. It can
also influence the state the host saves in a snapshot.

## In scope

jillclimb's threat model covers the compilers, runtimes, shared libraries and
extensions, including the JavaScript–WebAssembly bridge. Report interpreter
flaws that let a guest do any of the following.

- Gain unauthorized access to another realm or store, forge an identity or use a
  capability the host withheld.
- Crash the process, corrupt state or bypass a host limit.
- Monopolize a thread between fuel checks, even if the interpreter charges for
  the work later.
- Force disproportionate work during save or restore. Both operations must
  preserve spent fuel without charging the guest.

## Out of scope

Host responsibilities fall outside jillclimb's threat model. We assume the host
supplies the interpreter, follows its API contracts, authenticates snapshots and
bytecode caches, and bounds its own services.
