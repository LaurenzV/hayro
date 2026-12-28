# Hayro test suite

This directory contains the snapshot tests, which render real-world PDFs and compare the pages against reference images. They ensure that there are no regressions in rendering when applying changes to the code base.

Panics, and behavior that a small PDF can show, are covered by unit tests or by the tests in `<crate>/tests/` instead. They build their PDFs with `PdfBuilder` from the `hayro-test-support` crate in `support`.

## Introduction
A number of the PDFs that are used as part of the tests can be found inside of the `pdfs` folder. However, the vast majority are not included in this repository. They are hosted on a Cloudflare R2 object storage and the test runner downloads the ones it needs into the `downloads` folder the first time they are required, together with the CJK fallback fonts in the `assets` folder.

There are four different categories of tests:
- Custom tests, which include custom-selected PDFs (like for example from the hayro issue tracker).
- pdf.js tests, which have been copied from the pdf.js regression test suite.
- PDFBox tests, which have been copied from the PDFBox issue tracker.
- Corpus tests, which are taken from the [large-scale PDF corpus](https://pdfa.org/new-large-scale-pdf-corpus-now-publicly-available/).

Each test category has its own manifest file, defining the names of the tests as well as some additional metadata. The raster tests are created from these manifests when the test runner starts, so adding a new test only requires adding an entry to the corresponding manifest.

## Running the tests

```bash
cargo test -p hayro-tests --release
```

The test suite uses its own test runner, which runs all tests in parallel and shows the tests that are currently running as well as all failures as they happen. Arguments after `--` select the tests to run and change how they are run:

```bash
# Run all tests whose name contains `pdfjs_` or `write::`.
cargo test -p hayro-tests --release -- pdfjs_ write::
# Run a single test.
cargo test -p hayro-tests --release -- --exact raster::pdfjs_alphatrans
# List the selected tests without running them.
cargo test -p hayro-tests --release -- --list svg::
# Don't download anything, skip tests whose files are missing instead.
cargo test -p hayro-tests --release -- --offline
```

Run `cargo test -p hayro-tests --release -- --help` to see all options.

## Reference images

The rendered pages are compared against reference images, which are not checked into the repository. Instead, `references.lock` stores a hash of every reference image, and the images themselves are stored on the R2 object storage under their hash. When a page renders exactly like its reference image, its hash matches and the test passes without needing the image at all. Otherwise, the test runner downloads the reference image into the `references` folder and compares both images.

The reference images are rendered on macOS. Since other platforms round slightly differently in a few places, the tests accept deviations of up to 3 per color channel. Some tests deviate by more than that on some pages, in which case `"max_diff_pixels": <n>` in their manifest entry allows up to `n` pixels per page to deviate further.

If a page differs from its reference image or doesn't have one yet, the test fails, and the test runner writes a report to `report.html`. It lists every affected page and lets you compare it with its reference side by side, as a diff overlay or by flipping between the two.

A change that affects rendering or adds a test has to update `references.lock` in the same commit. Running the tests with `HAYRO_CI=1` compares exactly, doesn't fail on changed or new pages, and writes the resulting lockfile to `ci/references.lock` and the new reference images to `ci/images`:

```bash
HAYRO_CI=1 cargo test -p hayro-tests --release
```

Check that `ci/references.lock` only differs from `references.lock` for the pages you expect, copy it over `references.lock` and delete `ci/`. The new images in `ci/images` are uploaded to the object storage by a maintainer.

To also keep the rendered output of every test (the PNGs, SVGs and PDFs) in the `store` folder, pass `--store`.

## Test types
There are currently three different types of tests:
- Raster tests: This category makes up the bulk and ensures that PDFs are rasterized correctly.
- SVG tests: Those tests are for testing `hayro-svg` by rendering the resulting SVGs with `resvg`. A manifest entry is turned into an SVG test by adding `"svg": true` to it.
- Write tests: Those are for the `hayro-write` crate, which is considered internal. You can ignore those.

## Other
The eventual goal is to have test PDFs from all major issue trackers (pdf.js, PDFBox, mupdf/ghostscript and Chromium) in our test
suite. The state for each is as follows:
- PDFBox: I manually went through all issues and included the ones I deemed necessary. 
- pdf.js: A large number of tests have been ported, but not all yet. I also still need to go through the pdf.js issue
  tracker to find other issues that haven't been included in the test suite or are still open.
- mupdf/ghostscript: Not ported yet.
- Chromium: PDFs have been taken from the [PDFium issue tracker](https://issues.chromium.org/issues?q=componentid:1586257%20-title:fuzz).
  The PDFIum repo also has some rendering tests, but since those are rather basic it is not planned to run those in
  hayro.

## Last synced test
The following shows the last synced test for each issue tracker, so that we know where to continue from:
- PDFBox: PDFBOX-6024
- Chromium: last_modified <= 2025-03-14.