# javak-lsp: a Java and Kotlin language server

[![license: GPL-3.0](https://img.shields.io/github/license/adzimzf/javak-lsp)](LICENSE)
[![release](https://img.shields.io/github/v/release/adzimzf/javak-lsp?include_prereleases)](https://github.com/adzimzf/javak-lsp/releases)
[![lint](https://github.com/adzimzf/javak-lsp/actions/workflows/lint.yml/badge.svg)](https://github.com/adzimzf/javak-lsp/actions/workflows/lint.yml)

javak-lsp is one Language Server Protocol (LSP) server for Java and Kotlin. It works in any editor that has an LSP client, such as Neovim, Helix, Zed and VS Code. Java and Kotlin share one index, so go to definition, references and rename work across both languages in the same project.

The goal is to answer like JDTLS (for Java) and the Kotlin LSP (for Kotlin), but faster and with less memory than running both servers side by side. The server is written in Rust. It reads the declarations of your libraries from their class files without a JVM.

Status: pre-release (`0.1.0`). Every pull request merged into `main` publishes a release candidate.

## Quickstart

1. Install the server:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/adzimzf/javak-lsp/main/scripts/install.sh | sh
   ```

2. Add the server to your editor (see [Editor setup](#editor-setup)).
3. Open a folder that has a Maven or Gradle project. The server indexes the project and fetches the library sources.

## Install

The command above installs the newest release, release candidates included, as `~/.local/bin/javak-lsp`. It also installs `javak-debug-server.jar` in `~/.local/share/javak-lsp`. Run it again to update.

| Option | What it does |
| --- | --- |
| `--stable` | Skips release candidates. |
| `--version v0.1.0-rc.3` | Installs that release. |
| `--prefix /usr/local` | Installs in another place. |

It supports Linux and macOS, on x86_64 and arm64. If `~/.local/bin` is not on your `PATH`, add it.

## Requirements

- A JDK, to read the JDK's own sources. The JDK must include `src.zip`. A JRE does not.
- Maven or Gradle, to fetch the sources of your libraries. A project without a build file still works. It is one project at its root.

## Editor setup

javak-lsp talks over standard input and output. Start `javak-lsp` with no arguments for `java` and `kotlin` files. These examples use the usual settings of each editor.

### Neovim (0.11 or newer)

```lua
vim.lsp.config("javak-lsp", {
  cmd = { "javak-lsp" },
  filetypes = { "java", "kotlin" },
  root_markers = { "settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts", "pom.xml", ".git" },
  init_options = {
    dependencySync = "auto",
    indexingOptions = { decompileLibraries = "onDemand" },
  },
})
vim.lsp.enable("javak-lsp")
```

### Helix

In `languages.toml`:

```toml
[language-server.javak-lsp]
command = "javak-lsp"

[language-server.javak-lsp.config]
dependencySync = "auto"

[[language]]
name = "java"
language-servers = ["javak-lsp"]

[[language]]
name = "kotlin"
language-servers = ["javak-lsp"]
```

### Other editors

Any LSP client can run `javak-lsp` over standard input and output. Give it the language ids `java` and `kotlin`, and send the [settings](docs/configuration.md) as `initializationOptions`. For debugging, an editor that is set up for the debugger of JDTLS works unchanged. See [Debugging](docs/debugging.md).

## Features

| Feature | Java | Kotlin |
| --- | --- | --- |
| Go to definition, references, rename | yes | yes |
| Across Java and Kotlin | yes | yes |
| Hover, completion, outline, folds, semantic tokens | yes | yes |
| Library sources and decompiled classes | yes | yes |
| Diagnostics | syntax, plus the Eclipse checks that the sources settle | yes |
| Formatting | yes, as JDTLS formats | no |
| Debugging (JDTLS debug commands) | yes | yes |

How each part works: [How javak-lsp works](docs/how-it-works.md).

## Compared with JDTLS and the Kotlin LSP

javak-lsp does not replace every feature of the two servers. It does not do hot code replace in the debugger. It does not format Kotlin. A diagnostic rule speaks only when the sources settle the answer, and leaves the rest to JDTLS.

The repository has a benchmark that asks JDTLS questions on real projects, asks javak-lsp the same, and shows the answers that differ. Run `just benchmark`. See [Development](docs/development.md). Every pull request runs it in CI.

## Documentation

- [Configuration](docs/configuration.md): every setting and variable.
- [How javak-lsp works](docs/how-it-works.md): workspace, libraries, JDK and formatting.
- [Debugging](docs/debugging.md): the debug commands and how to start a session.
- [Troubleshooting](docs/troubleshooting.md): the usual problems and their causes.
- [Development](docs/development.md): code layout, tests and the benchmark.
- [Architecture rules](ARCHITECTURE.md)

## Contributing

Read [AGENT.md](AGENT.md) for the roles and rules of this repository. Run `just lint` and `cargo test` before you open a pull request. Report a bug on [GitHub issues](https://github.com/adzimzf/javak-lsp/issues). Include your editor, your OS, your Java version and the server log.

## License

GPL-3.0. See [LICENSE](LICENSE).
