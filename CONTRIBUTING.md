# Contributing to MarkAround

Thanks for your interest. Bug reports, ideas and pull requests are welcome.

## Before you start

- For anything larger than a small fix, open an issue first so we can agree
  on the approach.
- Read [GLOSSARY.md](GLOSSARY.md) (the project's vocabulary),
  [CODING_STANDARDS.md](CODING_STANDARDS.md) and the
  [ADRs](docs/adr/). Two rules are strict:
  - **Lossless save** ([ADR-0002](docs/adr/0002-lossless-save-policy.md)):
    text the user did not touch is saved byte for byte. Never re-serialize a
    Document from a parsed tree; tables are the one exception.
  - **Crate boundaries** ([ADR-0001](docs/adr/0001-gpui-kit-shell-custom-canvas.md)):
    only `markaround-app` depends on GPUI.
- Dependencies must be permissive or MPL-2.0; never GPL or AGPL
  ([deny.toml](deny.toml)). If `Cargo.lock` changes, regenerate the
  third-party licence list with `scripts/make-licenses`.

## Making a change

1. On Debian/Ubuntu, install GPUI's system libraries:
   `scripts/setup-linux-dev.sh`.
2. Make the change, with a test. A bug fix gets a regression test.
3. Run `scripts/check` (formatting, Clippy, tests, cargo-deny; the same as
   CI) and make sure it passes. `scripts/check --no-deny` skips cargo-deny if
   you do not have it installed.
4. Open a pull request saying what changed and why. If it changes something
   users see, update [README.md](README.md) too.

## Licence

By contributing, you agree that your contribution is licensed under the
[Apache License 2.0](LICENSE), as section 5 of the licence describes.
