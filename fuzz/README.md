# Fuzzing

Coverage-guided fuzzing of the parsers that see network data before anything has
vouched for it. Property tests cover the same "never panics" promise; a fuzzer finds
the inputs a generator would not think of.

## Targets

| Target | Feeds | Why |
|---|---|---|
| `decode` | The picture decoder, with layout and geometry chosen by the input | The one parser that runs on a stream before it is trusted |
| `picture_header` | The video extension header | Parsed before the payload, and carries strings |
| `frame` | The container header and the split of its payload | The arithmetic on lengths is where an overflow would live |

## Running

```sh
cargo install cargo-fuzz          # once
cargo +nightly fuzz run decode -- -max_total_time=60
cargo +nightly fuzz run picture_header -- -max_total_time=60
cargo +nightly fuzz run frame -- -max_total_time=60
```

A crash is a defect in the library, not in the target: the target only passes
bytes along. Reproduce it with the printed artefact:

```sh
cargo +nightly fuzz run decode fuzz/artifacts/decode/crash-<hash>
```

Then add the input to `crates/avconduit-relay/tests/properties.rs` as a fixed case so
the regression is caught without a fuzzer.

## On Windows

`cargo-fuzz` needs a sanitizer runtime that the MSVC toolchain does not provide, so
`cargo fuzz run` does not work on Windows today. On that platform the same promise is
checked by the deterministic corpus fuzzer, which mutates valid streams and runs in
an ordinary test:

```sh
cargo test -p avconduit-relay --test fuzz_corpus
```

It mutates a valid payload and a valid container (bit flips, truncation, inserted
bytes, one to three mutations per round, 512 rounds per property) and requires every
parser to answer instead of unwinding. It runs in about half a second, so it belongs
in every developer loop, not just CI.

## In CI

`.github/workflows/ci.yml` has a `fuzz` job: Ubuntu, nightly, sixty seconds per
target. A crash there fails the build and leaves the artefact in `fuzz/artifacts/`.

The targets above are written so they build and run unchanged on Linux and macOS,
which is where they belong in CI.
