<h1 align="center">A Java and Kotlin language server with full interop</h1>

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

<!-- benchmark:start -->
| Feature | Priority | Java (JDTLS) | Kotlin (Kotlin LSP) |
| --- | --- | ---: | ---: |
| Completion | P0 | 66.7% | 4.8% |
| Definition | P0 | 100% | 84.7% |
| Diagnostics | P0 | 95.7% | 55.2% |
| Hover | P0 | 91.7% | 72.5% |
| References | P1 | 54.8% | 34.2% |
| Rename | P1 | 93.9% | 26.2% |
| Signature help | P1 | 100% | 0% |
| Call hierarchy | P2 | 0% | 0% |
| Code action | P2 | 26.7% | 0% |
| Declaration | P2 | 100% | 95.2% |
| Document highlight | P2 | 91.7% | 8.8% |
| Implementation | P2 | 89.5% | 56.1% |
| Prepare rename | P2 | 100% | 97.6% |
| Selection range | P2 | 100% | 100% |
| Type definition | P2 | 100% | 76.3% |
| Type hierarchy | P2 | 75% | 8.3% |
| Workspace symbol | P2 | 0% | 0% |

Each value is how many answers agree with the other server, in the best benchmark run so far (`P0` is the most important). A scheduled run compares both servers on real projects every hour. See [Development](docs/development.md#benchmark). `–` means no run asked enough questions yet.
<!-- benchmark:end -->

How each part works: [How javak-lsp works](docs/how-it-works.md).

## License

GPL-3.0. See [LICENSE](LICENSE).
