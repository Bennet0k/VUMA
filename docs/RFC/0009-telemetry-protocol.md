# 0009 · Local telemetry

## Problem

Give the Monitor trustworthy data from multiple operating modes.

## Proposed solution

Use schema-versioned local JSON snapshots. Add a bounded event stream if scheduler instrumentation needs it.

## Alternatives and trade-offs

Polling is straightforward and misses short events. Streaming adds buffering and backpressure.

## Correctness and hardware constraints

Label simulated sources and units. Keep local reporting independent of GPU capability and optional fields.

## Implementation plan

Maintain schema 1 for the synthetic dashboard, then add explicit timestamps and replay fixtures.

## Test plan

Validate required fields and reject incompatible schema versions in the consumer.

## Status

Snapshot implemented. Streaming and replay pending.
