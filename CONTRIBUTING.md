# Contributing to samd21-embassy

Thank you for your interest in contributing to samd21-embassy. This document explains how to set up, change, test and submit work on it.

## Table of Contents

- [Code of Conduct](#code-of-conduct)
- [Getting Started](#getting-started)
- [Development Setup](#development-setup)
- [How to Contribute](#how-to-contribute)
- [Coding Standards](#coding-standards)
- [Commit Convention](#commit-convention)
- [Pull Request Process](#pull-request-process)
- [Testing](#testing)
- [Documentation](#documentation)
- [Releasing](#releasing)
- [License](#license)

## Code of Conduct

We are committed to providing a welcoming and inclusive environment for everyone, regardless of background or experience level. Reports and contributions are welcome in English or French.

Please be respectful, constructive, and professional in all interactions.

## Getting Started

samd21-embassy gives the SAMD21 what Embassy applications are built on: an `embassy-time` driver on the RTC, and an `embassy-usb` driver for the USB device peripheral. Before contributing, we recommend:

1. Reading the [README](README.md), and the documentation of the crate you want to change (`cargo doc --open`): each explains how it works and why
2. Familiarizing yourself with [Embassy](https://embassy.dev/) and with [`atsamd-hal`](https://github.com/atsamd-rs/atsamd), which both crates sit on
3. Having the SAMD21 datasheet at hand (DS40001882): the RTC and USB chapters, and their "Synchronization" sections above all

## Development Setup

### Prerequisites

- **Rust** 1.88 or later, with the chip's target: `rustup target add thumbv6m-none-eabi`
- **A SAMD21 board**, for any change to what runs on the chip. The PC tests cover the arithmetic, not the registers.
- **A flashing tool**: `bossac` from the Arduino SAMD core for boards with Arduino's bootloader, or a debug probe

## How to Contribute

### Reporting Bugs

Open an issue on GitHub with:

- A clear, descriptive title
- Steps to reproduce the behavior - the smallest program that shows it, if you can
- Expected vs. actual behavior
- The crate and its version, the board, the Rust version, and the clock setup (`with_external_32kosc` or `with_internal_32kosc`)
- For a timing bug, numbers: ticks, periods, how long it ran
- For a USB bug, the host's operating system, the class, and what the host's logs say: `dmesg` on Linux, the Device Manager on Windows

### Reporting a Board

"It works on my XIAO" - or it does not - is as useful as code. Open an issue with the board, the host's operating system, the crate version, and the output of `hil/hil.py`. Each one widens what the crates are known to work on.

### Suggesting Features

Open an issue with the `enhancement` label. Describe:

- The problem your feature would solve
- Your proposed approach
- Any alternatives you considered

### Submitting Code

1. Fork the repository
2. Create a branch from `main` (`git checkout -b feat/my-feature`)
3. Make your changes following the [coding standards](#coding-standards)
4. Add or update tests as appropriate
5. Run the same checks as continuous integration (see [Testing](#testing))
6. Submit a pull request

## Coding Standards

- Follow the official [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/)
- Run `cargo fmt --all` before every commit
- Keep `cargo clippy --workspace -- -D warnings` (the code for the chip) and `cargo clippy-pc` (the tests) clean
- Document public items with `///`, and say why as well as what: most of these drivers' rules come from the datasheet or from something seen on the chip, and the comment is where that belongs
- Keep arithmetic out of the register code - `arith.rs` in the time driver, `packet.rs` in the USB driver - with a test: it is the part that can be checked without a board, and the part where a wrap or an off-by-one hides
- `unsafe` only where the hardware needs it - registers, the DMA's memory - and every `unsafe` block with a `// SAFETY:` comment saying why it holds

## Commit Convention

We follow [Conventional Commits](https://www.conventionalcommits.org/):

```
<type>(<scope>): <short description>

[optional body]

[optional footer]
```

**Types:**

| Type       | Description                                             |
|------------|---------------------------------------------------------|
| `feat`     | New feature                                             |
| `fix`      | Bug fix                                                 |
| `refactor` | Code change that neither fixes a bug nor adds a feature |
| `docs`     | Documentation only                                      |
| `test`     | Adding or updating tests                                |
| `perf`     | Performance improvement                                 |
| `ci`       | CI configuration                                        |
| `chore`    | Build process, dependencies, tooling                    |

**Scopes:** `time`, `usb`, `examples`, `ci`

**Examples:**

```
feat(usb): report suspend and resume from the SUSPEND and WAKEUP flags
fix(time): wait for COUNT to catch up when the compare fires
test(usb): cover a transfer that ends on a packet boundary
docs(time): explain why RCONT hangs the chip
```

## Pull Request Process

1. **One concern per PR.** Don't mix a bug fix with a refactor.
2. **Describe what and why.** The PR description should explain the change, not just list files.
3. **Say what it ran on.** A change to what runs on the chip names the board and what was measured or seen.
4. **Link related issues.** Use `Closes #42` or `Relates to #17`.
5. **All CI checks must pass:** formatting, every chip variant, the examples, Clippy and the documentation with warnings denied, the tests, and the minimum Rust version.
6. **Squash commits** before merging if the history is noisy. Keep meaningful commits if each one is self-contained.

### PR Template

```markdown
## What

Brief description of the change.

## Why

What problem does this solve? Link to issue if applicable.

## How

Key implementation details or design decisions.

## Testing

How was this tested? New tests added? On which board, and the `hil/hil.py` report?

## Checklist

- [ ] `cargo fmt --all` applied
- [ ] `cargo clippy --workspace -- -D warnings` and `cargo clippy-pc` pass
- [ ] `cargo test-pc` passes
- [ ] Documentation and CHANGELOG updated (if applicable)
- [ ] Every new `unsafe` block has a `// SAFETY:` comment
```

## Testing

### Running Tests

```bash
# The same checks as continuous integration
cargo fmt --all -- --check
for chip in samd21e samd21el samd21g samd21gl samd21j; do
  cargo build -p samd21-embassy-time -p samd21-embassy-usb --features "$chip"
done
cargo build --release -p samd21-embassy-examples
cargo clippy --workspace -- -D warnings
cargo clippy-pc
cargo test-pc
RUSTDOCFLAGS="-D warnings" cargo doc -p samd21-embassy-time -p samd21-embassy-usb --features samd21g --no-deps

# Tests for one crate
cargo test --lib --target host-tuple --features samd21g -p samd21-embassy-usb

# With output
cargo test-pc -- --nocapture
```

`cargo test-pc` runs on the PC, whatever the PC: it is `cargo test` for the host's own target, since the default target of this repository is the chip.

Changes to what runs on the chip must also pass the hardware-in-the-loop test on a board, on at least one host operating system: flash the `hil` example and run `python hil/hil.py` - see [hil/README.md](hil/README.md). Paste its report into the pull request.

### Writing Tests

- Place unit tests in a `#[cfg(test)] mod tests` block at the bottom of the file
- Test the pure modules (`arith.rs`, `packet.rs`): that is what runs without a board
- Use descriptive test names that state the behavior: `a_deadline_inside_the_horizon_is_pushed_past_it`
- Test edge cases: the counter's wrap, empty transfers, transfers that end on a packet boundary, sizes between two hardware size codes

## Documentation

- **Code docs:** Use `///` for public items. Run `cargo doc -p samd21-embassy-usb --features samd21g --no-deps --open` to check the rendering.
- **READMEs:** The root README is the overview of the repository. Each crate's README is its page on crates.io. Keep them consistent with the code, and with each other where they describe the same thing.

## Releasing

Each crate is versioned and released on its own. Set the new version in the crate's `Cargo.toml`, add its section to the crate's `CHANGELOG.md`, commit, merge, then tag the merge on `main` with the crate's name and push the tag:

```bash
git tag samd21-embassy-usb-v0.1.1
git push origin samd21-embassy-usb-v0.1.1
cargo publish -p samd21-embassy-usb --features samd21g   # the chip, for the build cargo verifies
```

[Semantic versioning](https://semver.org): a change that breaks code written against the previous version bumps the minor version while the crates are 0.x, the major version from 1.0 on. So does moving to a new 0.x of `atsamd-hal`, `embassy-usb-driver` or `embassy-time-driver`: their types and traits are part of the crates' API. 1.0 comes once the `hil` bench has passed on a second board and a second host.

## License

By contributing to samd21-embassy, you agree that your contributions will be licensed under the [MIT License](LICENSE).

---

Questions? Open an issue on [GitHub](https://github.com/clemkraw/samd21-embassy-rs/issues).
