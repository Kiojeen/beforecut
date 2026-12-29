<p align="center"><img src="assets/icon.png" width="128" alt="The beforecut logo: a camel on a blue tile"></p>

# beforecut

The internet goes off for exams, a flight or a bad week. Which of your projects will still build? beforecut looks at every project in a folder and tells you while you can still download. It works on Windows, macOS and Linux.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/board-dark.png">
  <img src="docs/pictures/board-light.png" width="700" alt="The beforecut window. Eight projects stand as cards in three columns: Missing 3, Unsure 2 and Ready 3. Each card has the project's name, its package manager and a short reason. A blue button says: Download what is missing (3).">
</picture>

## The window

Start `beforecut-ui`, or `beforecut-ui <folder>`, and choose the folder your projects are in. Every project becomes a card under Missing, Unsure or Ready. You can then:

- choose a card, with the mouse or the arrow keys, to see its full reason and open its folder
- download what is missing, for one project or for all of them. You see every command and its folder first, and nothing runs until you agree
- follow the output, and cancel. That also stops the programs that were started
- watch the cards move to Ready. Each project is checked again after its download

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/commands-dark.png">
  <img src="docs/pictures/commands-light.png" width="700" alt="The question before a download, under the board. It lists three project folders, each with the full npm or pnpm command that will run there, and the buttons Cancel and Download.">
</picture>

## The command line

```
beforecut ~/Projects          # check
beforecut fetch ~/Projects    # download what is missing
beforecut prove -- cargo build   # run something with no network, to be sure (Linux only)
```

```
ready    npm     /home/me/Projects/docs
MISSING  cargo   /home/me/Projects/editor
                 serde_json v1.0.151, maybe more
unsure   gradle  /home/me/Projects/app
                 gradle-8.13-bin is here. For its libraries, run: beforecut prove -- ./gradlew --offline assemble
```

Checking never uses the internet, and never runs a program that a project brought along. npm, cargo and the others are taken from your PATH, not from the project.

## What it understands

| Kind | How it decides |
|---|---|
| Cargo | asks cargo itself, offline, for this machine's target. Add others with `--target aarch64-linux-android` |
| npm | every package is in `node_modules` at the right version, or in npm's cache, wherever `.npmrc` puts it |
| bun | the same, with bun's cache |
| pnpm | installed packages match the lockfile |
| yarn | only sees whether packages are installed |
| Gradle | the right Gradle version is downloaded. Libraries need a build: with `prove` on Linux, elsewhere with `gradlew --offline` |

Packages for other operating systems are ignored. So are hidden folders, like AppData on Windows. The exit code is 1 if anything is missing. `--json` is for scripts.

## What `fetch` runs

`fetch --dry-run` shows it first. Cargo runs `cargo fetch` and npm fills its cache without touching `node_modules`. bun, pnpm and yarn install from the lockfile. Install scripts of packages stay off everywhere. Gradle downloads itself, through the project's own `gradlew`.

## Limits

- `prove` needs Linux with user namespaces enabled. Windows and macOS cannot take the network away from one program, so there it only says so. `gradlew --offline` is a good test, but no proof: a plugin can still use the network.
- pnpm is judged by `node_modules`. If that is gone, the project counts as missing, even when pnpm's store still has the packages.
- npm packages that come from git count as missing until they are installed.
- On Windows, npm, pnpm and yarn cannot download in a network folder like `\\server\share`. Give it a drive letter first.
- A build script that downloads something is only caught by `prove`.
- Python, Go and others are not supported yet.

## Install

Download it from [Releases](https://github.com/Kiojeen/beforecut/releases) and unpack it. The programs are not signed: on Windows choose **More info**, **Run anyway**. On macOS run `xattr -dr com.apple.quarantine beforecut` in the folder where you unpacked it.

Or build it with [Rust](https://rustup.rs):

```
cargo install --path .
```

This installs both `beforecut` and `beforecut-ui`. For the command only, add `--no-default-features`.

## Licence

[MIT](LICENSE). The window uses [Slint](https://slint.dev), which has its own licence.
