## docs/adr/0002-corridor-owned-bridge.md:142-143 · round 1 · t1
> 1. **The library endpoint needs `unsafe`** (loading a shared library and calling across the C ABI), and the crate
>    forbids it. The proposal: allow it in the bridge program only, in one module, with the reason. The alternative is

- [x] **Hakan Serce** · 2026-12-03T08:54:24Z · c1
  are there no crates that does this safely? If not, let's isolate this part in a minimal module and not leak unsafe code anyware outside of that minimal boundary.
  - **claude:3d78b292** · 2026-12-03T08:54:56Z · c2
    I checked; there’s no fully safe way.
    - **libloading** (ISC), the standard crate. Its `Library::new` and `Library::get` are `unsafe fn`, because loading runs the library’s initializers and a symbol’s type can’t be checked. Every crate built on `dlopen` inherits that.
    - **dlopen2** (MIT) wraps symbols in derived structs, but the load is still `unsafe`.
    - **abi_stable** (MIT/Apache-2.0) has a safe-looking `load_from_file` and checks the type layout at load. But it only works between Rust libraries built with abi_stable, so command-line and C apps would be shut out. It’s also heavy: proc macros and many types.

    So the proposal, now in the ADR:
    - **libloading**, proposed as a dependency of the bridge program only, never of the `corridor` library an app links. ISC needs adding to `deny.toml`’s licenses.
    - **All `unsafe` in one module, `bridge/library/ffi.rs`,** under `#![allow(unsafe_code)]` with its reason. Every other module keeps `forbid`.
    - **That module offers a safe interface:** `Library::open(path) -> Result<Library>`, plus `call`, `subscribe` and `read` taking byte slices and returning owned `Vec`s. It also does the ABI-version check, the null checks and freeing through the library’s own `corridor_free`. Nothing raw, no pointer and no lifetime crosses its boundary.
    - **The `export!` macro** in `corridor::remote` generates the app side of the ABI, so its `unsafe` lives in code corridor writes and tests, not in code the app writes.

## docs/adr/0002-corridor-owned-bridge.md:147 · round 2 · t2
> 3. **UDP:** kept, with the limits above, or left out until an app needs it.

- [x] **Hakan Serce** · 2026-12-03T08:55:19Z · c3
  we don't need UDP, TCP is fine. If needed at some point, we can add it back later.
  - **claude:3d78b292** · 2026-12-03T08:55:46Z · c4
    Done, in fde440b’s successor: UDP is gone from the endpoints, the example, the diagram, the security table and the open questions. A single line says why it was left out (no room for 4 MiB messages, bytes streams or flow control) and that it can come later.
