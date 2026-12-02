# 0008 · Compatibility adapters

## Problem

Adopt VUMA without changing resource classes the runtime cannot model.

## Proposed solution

Wrap one buffer class behind a reversible feature switch and preserve the original resource path.

## Alternatives and trade-offs

Full replacement broadens coverage and couples debugging to many classes at once. A narrow integration builds evidence incrementally.

## Correctness and hardware constraints

Keep ordering, lifetimes, and error propagation compatible. Review the selected upstream revision and licensing before code changes.

## Implementation plan

Validate the runtime backend, then map explicit buffer accesses and fences for one adapter.

## Test plan

A/B synthetic results, deterministic fallback, and fence ordering.

## Status

Designed. External adapter implementation remains open.
