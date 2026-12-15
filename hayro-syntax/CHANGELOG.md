# Changelog

## [Unreleased]

## [0.10.0] - 2026-12-07

This release has an [MSRV] of 1.92.

### Added

- `Array::filter_iter` to iterate over the elements that can be read as a given type. ([#1935][] by
  [@Kristofp][])
- `Display` and `Error` implementations for `LoadPdfError` and `DecryptionError`. ([#1862][] by
  [@Its-Just-Nans][])

### Changed

- Flate streams are decoded with `miniz_oxide`, or with `zlib-rs` if the `unsafe` feature is
  enabled. ([#1765][], [#1766][], [#1767][] by [@LaurenzV][])
- Real numbers are read as the correctly rounded `f64`. ([#1652][] by [@yhay81][])
- Performance improvements. ([#1804][] by [@LaurenzV][], [#1898][], [#1918][], [#1923][], [#1926][]
  by [@Vantrongs][])

### Removed

- Breaking change: `DecryptionError::MissingIDEntry`. ([#1917][] by [@LaurenzV][])

### Fixed

- Fix several issues with encrypted files, such as owner passwords, non-ASCII passwords and missing
  or unknown crypt filters. ([#1763][], [#1907][], [#1910][], [#1911][], [#1912][], [#1913][],
  [#1914][], [#1915][], [#1917][] by [@LaurenzV][])
- Fix the colors of raw JPEG 2000 codestreams and the bit depth of indexed JPEG 2000 images.
  ([#1821][] by [@LaurenzV][], [#1881][] by [@Vantrongs][])
- Fix predictors for data that ends within a row. ([#1784][] by [@LaurenzV][])
- Improve the handling of broken and malformed files. ([#1743][] by [@ahmedzagh-auto][], [#1760][],
  [#1945][] by [@LaurenzV][], [#1872][] by [@mamicicekel][], [#1895][] by [@Vantrongs][], [#1934][]
  by [@Kristofp][])

## [0.9.0] - 2026-11-02

This release has an [MSRV] of 1.92.

### Added

- Support for the `Crypt` filter. ([#1684][] by [@Vantrongs][])
- `Stream::decoded_data` to decode streams that aren't images. ([#1688][] by [@LaurenzV][])

### Changed

- Breaking change: object numbers are now `u32` instead of `i32`. ([#1650][] by [@yhay81][])
- Breaking change: the fields of `Metadata` are now `Option<Box<[u8]>>`. ([#1489][] by
  [@Its-Just-Nans][])
- Breaking change: color operators store their components in a smaller `SmallVec`. ([#1524][] by
  [@LaurenzV][])
- JPEG 2000 images without an indexed color space are now always decoded to 8 bits. ([#1626][] by
  [@LaurenzV][])
- Raise the limits for the number of operands and the nesting depth of objects. ([#1599][] by
  [@yhay81][], [#1556][] by [@ndbroadbent][])
- Performance improvements. ([#1431][], [#1522][], [#1523][], [#1524][], [#1536][], [#1538][],
  [#1626][] by [@LaurenzV][], [#1545][] by [@yhay81][], [#1547][] by [@breferrari][], [#1570][] by
  [@Vantrongs][])

### Removed

- Breaking change: the `logging` feature. ([#1648][] by [@LaurenzV][])

### Fixed

- Fix line breaks in literal strings. ([#1607][] by [@peterudo][])
- Fix reading streams that refer to an external file. ([#1681][] by [@yhay81][])
- Improve the handling of broken and malformed files. ([#1423][] by [@LaurenzV][], [#1555][],
  [#1600][] by [@yhay81][], [#1567][], [#1568][], [#1570][], [#1572][], [#1579][], [#1595][] by
  [@Vantrongs][])
- Fix several panics, stack overflows and excessive allocations on malformed files. ([#1432][],
  [#1510][], [#1688][] by [@LaurenzV][], [#1501][] by [@sean0407][], [#1685][], [#1686][] by
  [@maxence-lefebvre][])

[@ahmedzagh-auto]: https://github.com/ahmedzagh-auto
[@breferrari]: https://github.com/breferrari
[@Its-Just-Nans]: https://github.com/Its-Just-Nans
[@Kristofp]: https://github.com/Kristofp
[@LaurenzV]: https://github.com/LaurenzV
[@mamicicekel]: https://github.com/mamicicekel
[@maxence-lefebvre]: https://github.com/maxence-lefebvre
[@ndbroadbent]: https://github.com/ndbroadbent
[@peterudo]: https://github.com/peterudo
[@sean0407]: https://github.com/sean0407
[@Vantrongs]: https://github.com/Vantrongs
[@yhay81]: https://github.com/yhay81

[#1423]: https://github.com/LaurenzV/hayro/pull/1423
[#1431]: https://github.com/LaurenzV/hayro/pull/1431
[#1432]: https://github.com/LaurenzV/hayro/pull/1432
[#1489]: https://github.com/LaurenzV/hayro/pull/1489
[#1501]: https://github.com/LaurenzV/hayro/pull/1501
[#1510]: https://github.com/LaurenzV/hayro/pull/1510
[#1522]: https://github.com/LaurenzV/hayro/pull/1522
[#1523]: https://github.com/LaurenzV/hayro/pull/1523
[#1524]: https://github.com/LaurenzV/hayro/pull/1524
[#1536]: https://github.com/LaurenzV/hayro/pull/1536
[#1538]: https://github.com/LaurenzV/hayro/pull/1538
[#1545]: https://github.com/LaurenzV/hayro/pull/1545
[#1547]: https://github.com/LaurenzV/hayro/pull/1547
[#1555]: https://github.com/LaurenzV/hayro/pull/1555
[#1556]: https://github.com/LaurenzV/hayro/pull/1556
[#1567]: https://github.com/LaurenzV/hayro/pull/1567
[#1568]: https://github.com/LaurenzV/hayro/pull/1568
[#1570]: https://github.com/LaurenzV/hayro/pull/1570
[#1572]: https://github.com/LaurenzV/hayro/pull/1572
[#1579]: https://github.com/LaurenzV/hayro/pull/1579
[#1595]: https://github.com/LaurenzV/hayro/pull/1595
[#1599]: https://github.com/LaurenzV/hayro/pull/1599
[#1600]: https://github.com/LaurenzV/hayro/pull/1600
[#1607]: https://github.com/LaurenzV/hayro/pull/1607
[#1626]: https://github.com/LaurenzV/hayro/pull/1626
[#1648]: https://github.com/LaurenzV/hayro/pull/1648
[#1650]: https://github.com/LaurenzV/hayro/pull/1650
[#1652]: https://github.com/LaurenzV/hayro/pull/1652
[#1681]: https://github.com/LaurenzV/hayro/pull/1681
[#1684]: https://github.com/LaurenzV/hayro/pull/1684
[#1685]: https://github.com/LaurenzV/hayro/pull/1685
[#1686]: https://github.com/LaurenzV/hayro/pull/1686
[#1688]: https://github.com/LaurenzV/hayro/pull/1688
[#1743]: https://github.com/LaurenzV/hayro/pull/1743
[#1760]: https://github.com/LaurenzV/hayro/pull/1760
[#1763]: https://github.com/LaurenzV/hayro/pull/1763
[#1765]: https://github.com/LaurenzV/hayro/pull/1765
[#1766]: https://github.com/LaurenzV/hayro/pull/1766
[#1767]: https://github.com/LaurenzV/hayro/pull/1767
[#1784]: https://github.com/LaurenzV/hayro/pull/1784
[#1804]: https://github.com/LaurenzV/hayro/pull/1804
[#1821]: https://github.com/LaurenzV/hayro/pull/1821
[#1862]: https://github.com/LaurenzV/hayro/pull/1862
[#1872]: https://github.com/LaurenzV/hayro/pull/1872
[#1881]: https://github.com/LaurenzV/hayro/pull/1881
[#1895]: https://github.com/LaurenzV/hayro/pull/1895
[#1898]: https://github.com/LaurenzV/hayro/pull/1898
[#1907]: https://github.com/LaurenzV/hayro/pull/1907
[#1910]: https://github.com/LaurenzV/hayro/pull/1910
[#1911]: https://github.com/LaurenzV/hayro/pull/1911
[#1912]: https://github.com/LaurenzV/hayro/pull/1912
[#1913]: https://github.com/LaurenzV/hayro/pull/1913
[#1914]: https://github.com/LaurenzV/hayro/pull/1914
[#1915]: https://github.com/LaurenzV/hayro/pull/1915
[#1917]: https://github.com/LaurenzV/hayro/pull/1917
[#1918]: https://github.com/LaurenzV/hayro/pull/1918
[#1923]: https://github.com/LaurenzV/hayro/pull/1923
[#1926]: https://github.com/LaurenzV/hayro/pull/1926
[#1934]: https://github.com/LaurenzV/hayro/pull/1934
[#1935]: https://github.com/LaurenzV/hayro/pull/1935
[#1945]: https://github.com/LaurenzV/hayro/pull/1945

[MSRV]: ../README.md#minimum-supported-rust-version-msrv

[Unreleased]: https://github.com/LaurenzV/hayro/compare/hayro-syntax-v0.10.0...HEAD
[0.10.0]: https://github.com/LaurenzV/hayro/compare/hayro-syntax-v0.9.0...hayro-syntax-v0.10.0
[0.9.0]: https://github.com/LaurenzV/hayro/compare/hayro-syntax-v0.8.0...hayro-syntax-v0.9.0
