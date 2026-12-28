# beforecut

The internet goes off for exams, a flight or a bad week. Which of your projects will still build? beforecut looks at every project in a folder and tells you while you can still download.

```
beforecut ~/Projects          # check
beforecut fetch ~/Projects    # download what is missing
beforecut prove -- cargo build   # run something with no network, to be sure
```

```
ready    npm     /home/me/Projects/docs
MISSING  cargo   /home/me/Projects/editor
                 serde_json v1.0.151, maybe more
unsure   gradle  /home/me/Projects/app
                 gradle-8.13-bin is here. For its libraries, run: beforecut prove -- ./gradlew --offline assemble
```

Checking never uses the internet.

## What it understands

| Kind | How it decides |
|---|---|
| Cargo | asks cargo itself, offline, for this machine's target. Add others with `--target aarch64-linux-android` |
| npm | every package is in `node_modules` at the right version, or in npm's cache |
| bun | the same, with bun's cache |
| pnpm | installed packages match the lockfile |
| yarn | only sees whether packages are installed |
| Gradle | the right Gradle version is downloaded. Libraries need `prove` |

Packages for other operating systems are ignored. The exit code is 1 if anything is missing. `--json` is for scripts.

## What `fetch` runs

`fetch --dry-run` shows it first. Cargo runs `cargo fetch` and npm fills its cache without touching `node_modules`. bun and pnpm install from the lockfile with install scripts off. yarn runs a normal install. Gradle downloads itself.

## Limits

- `prove` needs Linux with user namespaces enabled.
- A build script that downloads something is only caught by `prove`.
- Python, Go and others are not supported yet.

## Install

```
cargo install --path .
```
