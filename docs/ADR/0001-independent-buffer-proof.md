# ADR 0001 · Independent buffer proof

Accepted for v0.0.1-alpha.

Keep the sparse, synchronous CPU buffer model in one Rust crate. Use logical page IDs as coherency identity, and adopt a separate D3D12 hardware probe for the first device checkpoint. This gives testable CPU semantics without depending on driver capability or upstream source access. It defers a common execution interface until hardware submission, readback, and completion rules are characterized.

Use a native Windows Forms Monitor as the initial desktop consumer. It requires the Windows PowerShell runtime and reuses the CLI workload protocol, with no GUI dependencies in Cargo.
