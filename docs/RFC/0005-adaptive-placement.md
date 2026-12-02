# 0005 · Adaptive placement

## Problem

React to GPU access patterns and budget without migration churn.

## Proposed solution

Collect local and non-local budget, size, last access, and estimated copy cost. Gate migration with hysteresis.

## Alternatives and trade-offs

Static VRAM-first gives a simple baseline. Adaptive decisions add telemetry and can regress streaming.

## Correctness and hardware constraints

Retain the authoritative copy until migration completes. Respect driver budget changes and hardware query failures.

## Implementation plan

Start with telemetry, add static placement, then compare adaptive policy under pressure.

## Test plan

Replay pressure traces and verify byte equality, bounded migrations, and residency counters.

## Status

Designed. Budget-aware runtime pending.
