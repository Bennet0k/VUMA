# 0001 · Runtime and backend boundary

## Problem

Separate guest buffer semantics from execution and tooling.

## Proposed solution

Keep address translation and coherency in Rust. Define a backend contract for transfer plans and completion when connecting the hardware path.

## Alternatives and trade-offs

A monolithic runtime simplifies the first call path and couples it to Windows. A trait today would be shaped by only the CPU model.

## Correctness and hardware constraints

Completion must be verified before an authoritative copy can be dropped. D3D12 capability varies by device.

## Implementation plan

Connect the committed-buffer probe to the Rust model using explicit plans and completion.

## Test plan

Exercise the same bytes across reference, shadow, and real hardware paths and inject submission errors.

## Status

CPU architecture implemented. Hardware integration designed.
