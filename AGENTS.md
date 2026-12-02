# VUMA development rules

1. Verify files, APIs, and source references.
2. Inspect the repository before editing.
3. Preserve user changes.
4. Retain working implementations unless the task calls for replacement.
5. Treat TODOs as open work.
6. Report test failures.
7. Measure performance before claiming improvements.
8. Require a technical justification for unsafe Rust.
9. Document the safety invariants for every unsafe block.
10. Prefer small, verifiable changes.
11. Run formatting.
12. Run cargo check.
13. Run cargo test.
14. Run Clippy.
15. Check documentation.
16. Update CHANGELOG.
17. Update DEVELOPMENT_STATUS.
18. Record technical debt.
19. Keep experimental integrations reversible.
20. Minimize dependencies.
21. Keep telemetry local.
22. Record skipped GPU tests separately.
23. Label simulated backends and mock behavior explicitly.
24. Avoid destructive Git operations.
25. The owner authorizes publishing major verified VUMA changes to GitHub. Obtain owner authorization for publication outside that scope.
26. Obtain separate authorization before installing drivers or changing Windows system configuration.
27. Use a verifiable reference backend when hardware is unavailable.
28. Use fixed seeds for reproducibility.
29. Measure dirty-tracking overhead.
30. Prioritize correctness, then stability, then performance.

Inspect → Plan → Implement → Build → Test → Fix → Document → Report.
