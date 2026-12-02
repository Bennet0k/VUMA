# 0002 · Guest address space

## Problem

Represent guest addresses and allow aliases independently of host addresses.

## Proposed solution

Keep checked 64 KiB logical mappings where the allocation handle scopes access and a process-unique page ID names shared backing.

## Alternatives and trade-offs

A flat dense table simplifies indexing and scales with reserved space. Monotonic IDs postpone recycling.

## Correctness and hardware constraints

Check bounds, stale handles, permissions, and overflow. Host pages and D3D12 tiling are separate.

## Implementation plan

Introduce range reuse with generations only after a stable resource lifecycle is available.

## Test plan

Cover cross-page writes, stale and foreign handles, aliases, and address overflow.

## Status

Implemented and tested for explicit byte buffers.
