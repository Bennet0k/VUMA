# 0010 · VUMA Monitor

## Problem

Inspect measured transfer behavior before a live integration exists.

## Proposed solution

Use a Windows Forms dashboard with a transfer chart, exact counters, and a workload control.

## Alternatives and trade-offs

A cross-platform stack would enable more reuse and adds build dependencies to the Windows-focused first cut.

## Correctness and hardware constraints

Keep sources and units visible. Real FPS and VRAM need measured data. Offer keyboard access through native controls.

## Implementation plan

Start with the synthetic dashboard, then add connection states, replay and diagnostic views when telemetry is ready.

## Test plan

Smoke-test control population and refresh from Rust CLI output. Review screenshot at default window size.

## Status

Initial desktop dashboard implemented and smoke-tested.
