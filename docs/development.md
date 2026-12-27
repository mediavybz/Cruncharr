# Development

Cruncharr is a Rust program with its web page built in. The page in `ui/` is a Rust
program as well, made with [Dioxus](https://dioxuslabs.com) and compiled to WebAssembly.
A small .NET 8 program, `cruncharr-fetcher`, loads the tracks of an episode. Install the
current stable Rust with `rustfmt` and `clippy`, a .NET SDK that targets .NET 8, Node.js
22 or newer, Git, and FFmpeg. MKVToolNix is needed to make MKV files.

The page needs two more things once. The version is the one of `wasm-bindgen` in
`ui/Cargo.toml`:

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked --root target/tools
```

```sh
sh scripts/build-ui.sh
dotnet build src/Cruncharr.Fetcher -c Release -o target/fetcher
cargo build
CRUNCHYROLL_CONFIG_PATH=target/run/cruncharr.yaml \
  CRUNCHARR_FETCHER=target/fetcher/cruncharr-fetcher target/debug/cruncharr
```

The page is then at <http://localhost:8585>. `WEB_HOST` and `WEB_PORT` change the address.
`cruncharr --help` lists what works without the page. Repeat both builds after a change
in `ui/`; styles are in `assets/css/app.css`. The Docker image builds everything itself.

## Checks

From the repository root:

```sh
node scripts/quality.cjs --base <base-commit>
```

Use the commit before your changes as the base. The command checks whitespace,
the JavaScript tools (`--part scripts`), Rust formatting, Clippy and tests of server and
page (`--part server`), and the C# formatting, build and tests (`--part fetcher`). Without
`--part` it runs all three. It does not modify source files. FFmpeg must be on PATH.

For focused checks:

```sh
cargo test --lib scheduler
cargo test -p cruncharr-ui calendar
dotnet test src/Cruncharr.Core.Tests/Cruncharr.Core.Tests.csproj
```

Verify UI changes in a browser and affected integrations against a test instance.
Never use live account credentials in tests or commit runtime configuration.
