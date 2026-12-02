# 0006 · Asynchronous execution

## Problem

Overlap independent transfers and shader work while respecting hazards.

## Proposed solution

Declare read/write ranges, lower independent work to queues, and track completion per queue.

## Alternatives and trade-offs

One serialized direct queue simplifies lifetime reasoning. Multiple queues add copy overlap and synchronization cost.

## Correctness and hardware constraints

Detect cycles and keep resources alive through fences. Hardware overlap varies by adapter.

## Implementation plan

Define tokens and dependency graph, then introduce copy and compute queues with backpressure.

## Test plan

Exercise cycle detection, submission failure, ordered completion, and independent overlap.

## Status

Designed. Single-queue hardware probe completed.
