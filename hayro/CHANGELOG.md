# Changelog

## [Unreleased]

## [0.10.0] - 2026-12-07

This release has an [MSRV] of 1.92.

### Changed

- Breaking change: updated the re-exported `hayro-interpret` to 0.10 and `vello_cpu` to 0.4. See the
  changelog of `hayro-interpret` for details. ([#1826][] by [@LaurenzV][])

### Removed

- The unused `image` dependency. ([#1950][] by [@tlmquintino][])

### Fixed

- Fix several issues with gradients and shadings. ([#1758][] by [@yhay81][], [#1827][], [#1839][] by
  [@LaurenzV][])
- Fix the stroke color of uncolored tiling patterns. ([#1885][] by [@Vantrongs][])
- Stroke dash patterns shorter than a pixel as solid lines. ([#1748][] by [@LaurenzV][])
- Apply the minimum stroke width inside Type 3 glyphs. ([#1940][] by [@LaurenzV][])
- Fix an overflow when placing cached glyphs. ([#1932][] by [@tonycoder-hub][])

## [0.9.0] - 2026-11-02

This release has an [MSRV] of 1.92.

### Added

- Initial support for text hinting. ([#1705][] by [@LaurenzV][])
- Initial support for glyph caching. ([#1706][] by [@LaurenzV][])
- `RenderSettings::aliasing_threshold` to control anti-aliasing. ([#1611][] by [@yhay81][])

### Changed

- Breaking change: updated the re-exported `hayro-interpret` to 0.9. See its changelog for details.
- Breaking change: `RenderSettings` has new fields. ([#1611][] by [@yhay81][], [#1705][], [#1706][]
  by [@LaurenzV][])
- Breaking change: `RenderCache` no longer implements `Clone`. ([#1704][] by [@LaurenzV][])
- Performance improvements. ([#1526][], [#1527][], [#1618][], [#1709][] by [@LaurenzV][], [#1609][]
  by [@alexwine36][], [#1612][] by [@yhay81][])

### Removed

- Breaking change: the `simd` feature. SIMD is now always used. ([#1638][] by [@LaurenzV][])
- Breaking change: the `logging` feature. ([#1648][] by [@LaurenzV][])

### Fixed

- Fix color bleeding when downscaling images with transparency. ([#1507][] by [@LaurenzV][])
- Fix several issues with tiling patterns. ([#1668][] by [@LaurenzV][], [#1335][] by [@zfsguy][])
- Fix the opacity of patterns. ([#1571][] by [@Vantrongs][])

[@alexwine36]: https://github.com/alexwine36
[@LaurenzV]: https://github.com/LaurenzV
[@tlmquintino]: https://github.com/tlmquintino
[@tonycoder-hub]: https://github.com/tonycoder-hub
[@Vantrongs]: https://github.com/Vantrongs
[@yhay81]: https://github.com/yhay81
[@zfsguy]: https://github.com/zfsguy

[#1335]: https://github.com/LaurenzV/hayro/pull/1335
[#1507]: https://github.com/LaurenzV/hayro/pull/1507
[#1526]: https://github.com/LaurenzV/hayro/pull/1526
[#1527]: https://github.com/LaurenzV/hayro/pull/1527
[#1571]: https://github.com/LaurenzV/hayro/pull/1571
[#1609]: https://github.com/LaurenzV/hayro/pull/1609
[#1611]: https://github.com/LaurenzV/hayro/pull/1611
[#1612]: https://github.com/LaurenzV/hayro/pull/1612
[#1618]: https://github.com/LaurenzV/hayro/pull/1618
[#1638]: https://github.com/LaurenzV/hayro/pull/1638
[#1648]: https://github.com/LaurenzV/hayro/pull/1648
[#1668]: https://github.com/LaurenzV/hayro/pull/1668
[#1704]: https://github.com/LaurenzV/hayro/pull/1704
[#1705]: https://github.com/LaurenzV/hayro/pull/1705
[#1706]: https://github.com/LaurenzV/hayro/pull/1706
[#1709]: https://github.com/LaurenzV/hayro/pull/1709
[#1748]: https://github.com/LaurenzV/hayro/pull/1748
[#1758]: https://github.com/LaurenzV/hayro/pull/1758
[#1826]: https://github.com/LaurenzV/hayro/pull/1826
[#1827]: https://github.com/LaurenzV/hayro/pull/1827
[#1839]: https://github.com/LaurenzV/hayro/pull/1839
[#1885]: https://github.com/LaurenzV/hayro/pull/1885
[#1932]: https://github.com/LaurenzV/hayro/pull/1932
[#1940]: https://github.com/LaurenzV/hayro/pull/1940
[#1950]: https://github.com/LaurenzV/hayro/pull/1950

[MSRV]: ../README.md#minimum-supported-rust-version-msrv

[Unreleased]: https://github.com/LaurenzV/hayro/compare/hayro-v0.10.0...HEAD
[0.10.0]: https://github.com/LaurenzV/hayro/compare/hayro-v0.9.0...hayro-v0.10.0
[0.9.0]: https://github.com/LaurenzV/hayro/compare/hayro-v0.8.0...hayro-v0.9.0
