# 0004 · Lazy coherency

## Problem

Suppress intermediate copies while preserving CPU and GPU observations.

## Proposed solution

Track one writer and a dirty interval per page in the prototype. Add explicit epochs when operations can be in flight.

## Alternatives and trade-offs

Eager copying is the baseline. Disjoint intervals or a bitmap would reduce false sharing and add tracking overhead.

## Correctness and hardware constraints

A partial write must preserve bytes outside the written range. Host synchronization must enforce actual GPU completion.

## Implementation plan

Profile dirty tracking before choosing bitmap or interval lists for the real backend.

## Test plan

Compare every modeled observation against reference with mixed writes and aliases. Add in-flight completion tests later.

## Status

Software interval model implemented and tested.
