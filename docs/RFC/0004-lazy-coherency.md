# 0004 · Lazy coherency

## Problem

Suppress intermediate copies while preserving CPU and GPU observations.

## Proposed solution

Use copy epochs to identify the authoritative side and publish freshness upon completion. Track dirty ranges with a bounding interval or an optional 4 KiB bitmap.

## Alternatives and trade-offs

Eager copying is the baseline. Disjoint intervals or a bitmap would reduce false sharing and add tracking overhead.

## Correctness and hardware constraints

A partial write must preserve bytes outside the written range. Host synchronization must enforce actual GPU completion.

## Implementation plan

Use the synchronous model's profiling results to choose how to plan transfers for the real backend. Keep the interval as the default in the current API.

## Test plan

Compare every modeled observation against reference with mixed writes and aliases. Add in-flight completion tests later.

## Status

Synchronous epochs, interval and bitmap policies, and profiling are implemented and tested. Real GPU completion remains in Phase 3.
