# Development

Cruncharr is a Rust program with its web page built in. A small .NET 8 program,
`cruncharr-fetcher`, loads the tracks of an episode. Install the current stable Rust
with `rustfmt` and `clippy`, a .NET SDK that targets .NET 8, Node.js 22 or newer, Git,
and FFmpeg. MKVToolNix is needed to make MKV files.

```sh
dotnet build src/Cruncharr.Fetcher -c Release -o target/fetcher
cargo build
CRUNCHYROLL_CONFIG_PATH=target/run/cruncharr.yaml \
  CRUNCHARR_FETCHER=target/fetcher/cruncharr-fetcher target/debug/cruncharr
```

The page is then at <http://localhost:8585>. `WEB_HOST` and `WEB_PORT` change the address.
`cruncharr --help` lists what works without the page.

## Checks

From the repository root:

```sh
node scripts/quality.cjs --base <base-commit>
```

Use the commit before your changes as the base. The command checks whitespace,
JavaScript syntax and tests (`--part page`), Rust formatting, Clippy and tests
(`--part server`), and the C# formatting, build and tests (`--part fetcher`). Without
`--part` it runs all three. It does not modify source files. FFmpeg must be on PATH.

For focused checks:

```sh
cargo test --lib scheduler
dotnet test src/Cruncharr.Core.Tests/Cruncharr.Core.Tests.csproj
node --test scripts/queue-order.test.js
```

Verify UI changes in a browser and affected integrations against a test instance.
Never use live account credentials in tests or commit runtime configuration.
