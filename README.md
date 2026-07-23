# dhyve - a deterministic hypervisor built on bhyve

This is the monorepo of dhyve, an open-source deterministic hypervisor.

Motivated by the difficulty of reproducing rare, timing-dependent bugs in distributed systems, dhyve leverages Intel VMX to create a deterministic execution environment for existing software, without modifications. Wall-clock time is replaced by a virtual time model derived from a deterministic count of executed branch instructions. Hardware randomness, timer interrupts, and I/O are intercepted and emulated deterministically.

Together with Director, our snapshot/branch/mutation harness for state-space exploration, dhyve provides an open foundation for Deterministic Simulation Testing, lowering the barrier to entry for systematic bug discovery in concurrent and distributed software.

Created by Peter Graugaard (@pgraug) and Nicholas Kristiansen (@nickzltk) for our bachelor's project at the Technical University of Denmark (DTU).

## Structure

The monorepo is organized into three parts:
- `dhyve/`: the modified bhyve hypervisor with deterministic execution features.
- `guest/`: the Alpine Linux guest image build scripts, kernel patches, and test layers.
- `dhv/`: the dhv CLI and `dhvd` daemon for building, testing, and inspecting deterministic test runs.

More details on each part can be found in their respective README files. The thesis pdf in the root directory may also be insightful for exploring the repository.

## Acknowledgements

The project is based on bhyve, the open-source hypervisor from FreeBSD. Big thanks to the contributors for their work.

We were also very inspired by the people at Antithesis (especially Will Wilson and Alex Pshenichkin). Their blog posts, talks and podcast episodes about their closed-source deterministic hypervisor helped us a lot in designing our architecture and avoiding pitfalls.
