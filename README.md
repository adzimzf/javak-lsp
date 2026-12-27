<h1 align="center">javak-lsp: a Java and Kotlin language server with full interop</h1>

<div align="center">

[![license: GPL-3.0](https://img.shields.io/github/license/adzimzf/javak-lsp)](LICENSE)
[![release](https://img.shields.io/github/v/release/adzimzf/javak-lsp?include_prereleases)](https://github.com/adzimzf/javak-lsp/releases)
[![lint](https://github.com/adzimzf/javak-lsp/actions/workflows/lint.yml/badge.svg)](https://github.com/adzimzf/javak-lsp/actions/workflows/lint.yml)

</div>

javak-lsp is one Language Server Protocol (LSP) server for Java and Kotlin. It works in any editor that has an LSP client, such as Neovim, Helix, Zed and VS Code. Java and Kotlin share one index, so go to definition, references and rename work across both languages in the same project.

Running JDTLS for Java and the Kotlin LSP for Kotlin has three costs. Each server runs its own JVM, so their memory use adds up. Each one indexes the project alone. Neither understands the other language, so a Java file cannot jump into Kotlin code, and a Kotlin file cannot jump into Java code. javak-lsp is one server with one index for both languages, and it answers like JDTLS for Java and like the Kotlin LSP for Kotlin. It reads the declarations of your libraries from their class files without a JVM.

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

## License

GPL-3.0. See [LICENSE](LICENSE).
