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

### OpenIDEA

[OpenIDEA](https://github.com/l0ng-ai/openidea) is an open source IDE written in Rust, with the keymap and tool windows of IntelliJ IDEA. It reads each language from a TOML file in a `languages` folder of its configuration directory:

- Linux: `~/.config/ai.l0ng.openidea/languages/`
- macOS: `~/Library/Application Support/ai.l0ng.openidea/languages/`
- Windows: `%APPDATA%\ai.l0ng.openidea\languages\`

A file with the `id` of a built-in language replaces the whole built-in definition, with no merge. Copy the built-in `java` file and the built-in `kotlin` file first. In each copy, replace the `[[language-servers]]` tables with this one:

```toml
[[language-servers]]
name = "javak-lsp"
command = "javak-lsp"
root-markers = ["settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts", "pom.xml"]
install-hint = "Install javak-lsp and make sure it is on the PATH"
initialization-options = { dependencySync = "auto" }
```

Restart the IDE. It reads the folder only at startup, and it skips a file that does not parse and writes the reason to its log. All regular servers of a language run side by side, so remove the other servers from the copy if you want only javak-lsp. javak-lsp takes no arguments, so leave out `args`. You can also change a server's command, arguments and options in **Settings > Languages & Frameworks > Language Servers**.

### VS Code

VS Code runs a language server only through an extension. javak-lsp has no extension of its own yet. Use the Generic LSP Client (v2) extension (`zsol.vscode-glspc`). It starts one server and takes the language ids as a list. In `settings.json`:

```json
{
  "glspc.server.command": "javak-lsp",
  "glspc.server.languageId": ["java", "kotlin"],
  "glspc.server.initializationOptions": {
    "dependencySync": "auto"
  }
}
```

The extension's last commit is from February 2025. Turn off other Java and Kotlin language extensions for the workspace, so that only one server answers. Set `glspc.trace.server` to `"verbose"` to see the messages.

### Zed

Zed adds a new language server only through an extension. javak-lsp has no Zed extension yet. An extension declares the server in `extension.toml`:

```toml
[language_servers.javak-lsp]
name = "javak-lsp"
languages = ["Java", "Kotlin"]
```

Its `language_server_command` method returns the command `javak-lsp`. The names in `languages` must match the `name` of the language in its `config.toml`. When an extension provides the server, you set it in Zed's `settings.json`:

```json
{
  "lsp": {
    "javak-lsp": {
      "binary": { "path": "/home/you/.local/bin/javak-lsp" },
      "initialization_options": { "dependencySync": "auto" }
    }
  },
  "languages": {
    "Java": { "language_servers": ["javak-lsp", "!jdtls", "..."] },
    "Kotlin": { "language_servers": ["javak-lsp", "!kotlin-language-server", "..."] }
  }
}
```

`path` must be an absolute path. `!name` removes a server from the list, and `"..."` keeps the other servers. Change the names after `!` to the servers that your Java and Kotlin extensions register.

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

## Tested projects

The benchmark asks javak-lsp and the other server the same questions about these open source projects, every hour. The list is `src/integrationtest/benchmark/catalog.rs`.

| Project | Language | Compared with | Version |
| --- | --- | --- | --- |
| [jsoup](https://github.com/jhy/jsoup) | Java | JDTLS | `jsoup-1.17.2` |
| [eladmin](https://github.com/elunez/eladmin) | Java | JDTLS | `master` |
| [Konsist](https://github.com/LemonAppDev/konsist) | Kotlin | Kotlin LSP | `v0.18.1` |
| [Strikt](https://github.com/robfletcher/strikt) | Kotlin | Kotlin LSP | `v0.35.1` |

## License

GPL-3.0. See [LICENSE](LICENSE).
