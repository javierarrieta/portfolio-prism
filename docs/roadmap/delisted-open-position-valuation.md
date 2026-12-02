# A delisted position still open is valued at zero

Status: **proposed, not started.** Recorded 2026-12-01, from the closed-position
pricing work.

## The defect

`stats_engine.rs:191-208` back-fills every date in the window with a spot price, in a loop
that runs before the per-date series loop at `:245`. When `get_price` fails it yields
`Decimal::ZERO` and the fallback inserts nothing, so a position that is **open** and whose
symbol no longer resolves is valued at zero on every day of the performance series. That
moves `portfolio_values`, `daily_returns` and `twr` — a wrong number rather than a refusal.

## Why it is not the closed-position bug

The fix for a *closed* position returns early when nothing is open, which
cannot be applied here: a position bought before the window and sold inside it was open on
every day up to the sale, so "open at the window end" is the wrong predicate and skipping
the fill would value those days at zero.

## What it needs

A per-date question rather than a per-window one, and a test asserting the series is
unchanged for an asset whose price resolves on every date but one. It cannot be done by
reusing the closed-position fix.
