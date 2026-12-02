# Architecture

The Cargo workspace contains the runtime library, D3D12 transport, CLI, and benchmark. Windows Forms consumes CLI JSON locally. The MSVC/DXC probe exercises hardware independently of the Rust model, and the sparse probe validates tile reuse in a separate executable.

```mermaid
flowchart LR
  Monitor --> CLI
  CLI --> Workload
  Benchmark --> Workload
  Workload --> Runtime
  Runtime --> AddressSpace
  Runtime --> PhysicalPages
  PhysicalPages --> Reference
  PhysicalPages --> Eager
  PhysicalPages --> Lazy
  Probe --> D3D12
```

Allocation handles scope virtual ranges. Page IDs scope physical backing and coherency shared across aliases. The Rust API requires exclusive access for operations that may synchronize data. See [the memory model](MEMORY_MODEL.md) and [the backend boundary RFC](RFC/0001-vuma-architecture.md).
