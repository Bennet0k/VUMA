# 0003 · Sparse memory

## Problem

Allocate backing only for addressed pages and retain alias semantics.

## Proposed solution

Separate reserve, map and first materialization. Prototype a reserved D3D12 buffer backed by pooled tiles.

## Alternatives and trade-offs

Use committed buffers as fallback. Sparse pooling saves backing but adds mapping work and fence ownership.

## Correctness and hardware constraints

Do not reuse a tile while the GPU can access it. Query the adapter tier and tiling of each resource.

## Implementation plan

Unit-test page accounting, then add a separate reserved-buffer GPU experiment.

## Test plan

Verify read/write across mapped tiles, unmap/remap after completion, and count committed heap bytes.

## Status

CPU sparse model tested. D3D12 sparse prototype pending.
