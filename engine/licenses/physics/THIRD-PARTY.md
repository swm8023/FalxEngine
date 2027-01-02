# Physics in Falx

Falx uses [Rapier 3D](https://github.com/dimforge/rapier) 0.36.1 for dynamics
and [Parry 3D](https://github.com/dimforge/parry) 0.31.1 for collision queries.
Their authors and the contributors to [nalgebra](https://github.com/dimforge/nalgebra),
[simba](https://github.com/dimforge/simba) and [glamx](https://github.com/dimforge/glamx)
make these libraries available under the Apache License, Version 2.0.

Falx also uses the Apache-2.0 option for [glam](https://github.com/bitshifter/glam-rs)
0.34.3. Falx supplies a local forwarding crate to share this implementation
with dependencies requesting the 0.33 API.

The following dependencies of the physics integration are available under
Apache-2.0 as well. Exact resolved versions are recorded in Cargo.lock.

- approx, downcast-rs, ena, heapless, matrixmultiply, nalgebra-macros
- num-bigint, num-complex, num-derive, num-integer, num-rational
- profiling-procmacros, rawpointer, robust, rstar, spade, typenum, wide

The Apache License, Version 2.0 is reproduced in the combined notices below.
