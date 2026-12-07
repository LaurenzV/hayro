# Changelog

## [Unreleased]

## [0.6.0] - 2026-12-07

This release has an [MSRV] of 1.92.

### Added

- `GlyphIdentifier::font_key`. ([#1790][] by [@nielsbosma][])

### Changed

- Breaking change: updated the re-exported `hayro-syntax` to 0.10. See its changelog for details.
- Breaking change: `GlyphIdentifier::cache_key` was renamed to `glyph_key`. ([#1790][] by
  [@nielsbosma][])
- Breaking change: character codes are passed as `CharCode`, which includes the length of the code.
  ([#1938][] by [@LaurenzV][])
- Improve the choice of fallback fonts. ([#1727][] by [@rahul05ranjan][], [#1902][], [#1909][] by
  [@arpanz][])
- Performance improvements. ([#1804][] by [@LaurenzV][])

### Fixed

- Improve the Unicode mapping of CID fonts and symbolic TrueType fonts. ([#1730][] by
  [@trypsynth][], [#1813][] by [@VerifiedIdiot][], [#1901][] by [@arpanz][], [#1928][] by
  [@Kristofp][])
- Fix the glyphs selected for some CID fonts. ([#1920][] by [@Vantrongs][], [#1938][] by
  [@LaurenzV][])
- Draw soft hyphens and non-breaking spaces in standard fonts. ([#1622][] by [@trypsynth][])

## [0.5.0] - 2026-11-02

This release has an [MSRV] of 1.92.

`hayro-font` now contains the PDF font handling that used to be part of `hayro-interpret`. It
replaces the previous, unrelated `hayro-font` crate (last released as 0.4.0).

### Added

- Initial release. ([#1696][], [#1699][] by [@LaurenzV][])
- Support for hinted glyph outlines. ([#1705][] by [@LaurenzV][])

[@arpanz]: https://github.com/arpanz
[@Kristofp]: https://github.com/Kristofp
[@LaurenzV]: https://github.com/LaurenzV
[@nielsbosma]: https://github.com/nielsbosma
[@rahul05ranjan]: https://github.com/rahul05ranjan
[@trypsynth]: https://github.com/trypsynth
[@Vantrongs]: https://github.com/Vantrongs
[@VerifiedIdiot]: https://github.com/VerifiedIdiot

[#1622]: https://github.com/LaurenzV/hayro/pull/1622
[#1696]: https://github.com/LaurenzV/hayro/pull/1696
[#1699]: https://github.com/LaurenzV/hayro/pull/1699
[#1705]: https://github.com/LaurenzV/hayro/pull/1705
[#1727]: https://github.com/LaurenzV/hayro/pull/1727
[#1730]: https://github.com/LaurenzV/hayro/pull/1730
[#1790]: https://github.com/LaurenzV/hayro/pull/1790
[#1804]: https://github.com/LaurenzV/hayro/pull/1804
[#1813]: https://github.com/LaurenzV/hayro/pull/1813
[#1901]: https://github.com/LaurenzV/hayro/pull/1901
[#1902]: https://github.com/LaurenzV/hayro/pull/1902
[#1909]: https://github.com/LaurenzV/hayro/pull/1909
[#1920]: https://github.com/LaurenzV/hayro/pull/1920
[#1928]: https://github.com/LaurenzV/hayro/pull/1928
[#1938]: https://github.com/LaurenzV/hayro/pull/1938

[MSRV]: ../README.md#minimum-supported-rust-version-msrv

[Unreleased]: https://github.com/LaurenzV/hayro/compare/hayro-font-v0.6.0...HEAD
[0.6.0]: https://github.com/LaurenzV/hayro/compare/hayro-font-v0.5.0...hayro-font-v0.6.0
[0.5.0]: https://github.com/LaurenzV/hayro/tree/hayro-font-v0.5.0
