# javak-lsp for OpenIDEA

Starts [javak-lsp](../../README.md) for Java and Kotlin files in
[OpenIDEA](https://github.com/l0ng-ai/openidea). Data-only plugin: no code, no
WebAssembly. It contributes one `[[contributes.languageServers]]` entry
(plugin API 1.24) to the built-in `java` and `kotlin` languages.

## Install

1. Install the server (`~/.local/bin/javak-lsp`, make sure that folder is on `PATH`):

   ```sh
   curl -fsSL https://raw.githubusercontent.com/adzimzf/javak-lsp/main/scripts/install.sh | sh
   ```

2. Install the plugin: Settings › Plugins › _Install Plugin from Disk…_ and pick
   this folder, or develop with it linked:

   ```sh
   openidea-plugin check plugins/openidea
   openidea-plugin link plugins/openidea
   ```

3. Accept the `process:javak-lsp` grant (high risk: it runs that program).

## Running next to jdtls and the Kotlin LSP

OpenIDEA's built-in definitions already list jdtls (Java) and kotlin-lsp
(Kotlin). A plugin's server is appended after them and cannot replace them, so
they run side by side. To use javak-lsp alone, disable `jdtls`, `java-analyzer`,
`kotlin-lsp`, `kotlin-language-server` and `kmp-lsp` in Settings › Languages &
Frameworks › Language Servers.

## Publishing

Pack and sign with `openidea-plugin pack`, then list it in
[openidea-plugins](https://github.com/l0ng-ai/openidea-plugins) (see its README).
