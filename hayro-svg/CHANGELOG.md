# Changelog

## [Unreleased]

## [0.10.0] - 2026-12-07

This release has an [MSRV] of 1.92.

### Changed

- Breaking change: updated the re-exported `hayro-interpret` to 0.10. See its changelog for details.

### Fixed

- Fix several issues with gradients. ([#1758][] by [@yhay81][], [#1827][] by [@LaurenzV][])
- Fix the stroke color of uncolored tiling patterns. ([#1885][] by [@Vantrongs][])

## [0.9.0] - 2026-11-02

This release has an [MSRV] of 1.92.

### Changed

- Breaking change: updated the re-exported `hayro-interpret` to 0.9. See its changelog for details.
- Breaking change: `RenderCache` no longer implements `Clone`. ([#1704][] by [@LaurenzV][])

### Removed

- Breaking change: the `logging` feature. ([#1648][] by [@LaurenzV][])

### Fixed

- Fix the opacity of patterns. ([#1571][] by [@Vantrongs][])

[@LaurenzV]: https://github.com/LaurenzV
[@Vantrongs]: https://github.com/Vantrongs
[@yhay81]: https://github.com/yhay81

[#1571]: https://github.com/LaurenzV/hayro/pull/1571
[#1648]: https://github.com/LaurenzV/hayro/pull/1648
[#1704]: https://github.com/LaurenzV/hayro/pull/1704
[#1758]: https://github.com/LaurenzV/hayro/pull/1758
[#1827]: https://github.com/LaurenzV/hayro/pull/1827
[#1885]: https://github.com/LaurenzV/hayro/pull/1885

[MSRV]: ../README.md#minimum-supported-rust-version-msrv

[Unreleased]: https://github.com/LaurenzV/hayro/compare/hayro-svg-v0.10.0...HEAD
[0.10.0]: https://github.com/LaurenzV/hayro/compare/hayro-svg-v0.9.0...hayro-svg-v0.10.0
[0.9.0]: https://github.com/LaurenzV/hayro/compare/hayro-svg-v0.8.0...hayro-svg-v0.9.0
