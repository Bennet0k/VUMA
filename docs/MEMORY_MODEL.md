# Memory model

An allocation reserves an aligned range in a software guest virtual address space. The Rust handle identifies the reservation and is supplied on every access. Offsets and size are checked with overflow detection. Virtual addresses and handles are process-local model values. A reservation, a Windows virtual address, and a D3D12 GPU virtual address have distinct meanings.

The runtime uses 64 KiB logical pages. A mapping ties a page-aligned slot to a physical page ID with read-only or read-write access. The last mapped page can be partially visible through the reservation. Different slots can alias one physical page. Read and write validate every span before changing backing bytes or the caller's output. Within a call, spans execute in ascending virtual-address order, so overlapping aliases have deterministic behavior. Unmapped access returns an error. Releasing a reservation removes its mappings. Destroying a still-mapped page returns an error. Allocation IDs are monotonic within the process and checked in their owning runtime. Aligned reservations can reuse released ranges. Adjacent released ranges coalesce. Releasing a reservation also recovers its alignment padding, and releasing the tail rewinds the address-space end. A new allocation starts with no mappings even at a recycled address.

A new physical page has implicit zero backing and both copy epochs start at zero. Reads can return zeros without allocating. The first write materializes 64 KiB for the selected side. After each validated, nonempty span is written, its copy receives a fresh runtime-local, monotonically increasing epoch. Every alias of that physical page observes the same epochs. A rejected access leaves the epochs and contents unchanged.

For the shadow policies the higher epoch identifies the authoritative copy. Dirty data is tracked as a bounding interval by default or, when configured, as a bitmap of sixteen 4 KiB chunks or a list of up to eight exact spans. The exact tracker merges touching or overlapping writes and uses a bounding interval after the ninth disjoint span in one dirty epoch. The interval can include clean gaps. The bitmap includes full touched chunks and groups adjacent chunks into copy runs. A transfer publishes the destination epoch after all runs have been copied, with one counter increment per run. A write from the stale side can skip synchronization when it overwrites the full recorded dirty extent. Other writes from the stale side synchronize before mutation. The reference keeps one canonical copy and publishes both epochs together. Eager synchronizes after each write. Lazy synchronizes on demand.

Allocated backing bytes count only page arrays. Access in the CPU models is explicitly instrumented and synchronous.

## Buffer resource lifetime

The buffer registry owns the virtual allocation and returns a generation-checked ID. Destroying a buffer releases its virtual range and mappings. The caller retains physical page ownership and can destroy a page after all aliases are released. A reused registry slot receives a fresh generation. The Rust CLI routes the hardware buffer paths through these IDs.

## External synchronous GPU work

`Runtime::transform_external` accepts a nonempty writable span in one logical page. It snapshots the authoritative bytes without modifying either copy. The external operation receives detached staging bytes and must return success only after completion and readback. A failure leaves bytes, versions and simulated transfer counters unchanged. On success the runtime writes back the returned bytes and advances the CPU copy epoch. The GPU copy inside the CPU model remains a simulation. The actual D3D12 allocation is temporary and lives only in the worker.

The first hardware workload tracks its own upload, dispatch and readback counts. It validates the worker's completion frame and checks every output byte against CPU Reference before committing. For unconfirmed completion the owned worker process exits or is terminated. It never recycles GPU objects into another submission. Persistent GPU ownership, textures, and general scheduling remain future work.
