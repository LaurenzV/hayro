# hayro-ccitt

[![Crates.io](https://img.shields.io/crates/v/hayro-ccitt.svg)](https://crates.io/crates/hayro-ccitt)
[![Documentation](https://docs.rs/hayro-ccitt/badge.svg)](https://docs.rs/hayro-ccitt)

<!-- cargo-rdme start -->

A decoder for CCITT fax-encoded images.

This crate implements the CCITT Group 3 and Group 4 fax compression algorithms
as defined in ITU-T Recommendations T.4 and T.6. These encodings are commonly
used for bi-level (black and white) images in PDF documents and fax transmissions.

The main entry point is the [`decode`] function, which takes encoded data and
[`DecodeSettings`], and outputs each decoded row as a list of color changes
through the [`RowSink`] trait that can be implemented according to your needs.

The crate is `no_std` compatible but requires an allocator to be available.

## Safety
Unsafe code is forbidden via a crate-level attribute.

## License
Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

[`decode`]: https://docs.rs/hayro-ccitt/latest/hayro_ccitt/fn.decode.html
[`RowSink`]: https://docs.rs/hayro-ccitt/latest/hayro_ccitt/trait.RowSink.html
[`DecodeSettings`]: https://docs.rs/hayro-ccitt/latest/hayro_ccitt/struct.DecodeSettings.html

<!-- cargo-rdme end -->
