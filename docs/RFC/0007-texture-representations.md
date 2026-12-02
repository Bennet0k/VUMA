# 0007 · Texture representations

## Problem

Translate guest formats and layouts while preserving aliases and writes.

## Proposed solution

Track a canonical guest representation and host subresource views with explicit conversion and freshness metadata.

## Alternatives and trade-offs

Keep guest linear storage for supported cases. Native textures have better GPU locality and need explicit conversion.

## Correctness and hardware constraints

Query copy footprints and validate compressed, swizzled, and typed view rules per format.

## Implementation plan

Start with one uncompressed format and one mip. Extend only after round-trip equivalence.

## Test plan

Check byte-accurate round trips, overlapping views, and writeback order.

## Status

Implemented the initial single-mip RGBA8 check. It verifies both the original and a rectangular update through D3D12 copy footprints and preserves guest row padding on writeback. A four-level RGBA8 chain verifies isolated replacement of one mip and preserves guest row padding. Aliases, freshness across views, compressed formats, and array slices remain open.
