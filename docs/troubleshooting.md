# Troubleshooting

## Types from the JDK are unknown, or hover shows nothing for `String`

The server reads JDK types from the `src.zip` file of a JDK. A JRE has no `src.zip`. Some Linux packages also leave it out (Debian and Ubuntu: install `openjdk-<version>-source`). The server writes a message to its log when the JDK has no `src.zip`.

If you have more than one JDK, set `javaHome` in the [configuration](configuration.md).

## Library types are unknown

1. Make sure that `gradle`, `gradlew`, `mvn` or `mvnw` can build the project from a terminal. The server asks the build tool for the dependencies.
2. Make sure that `dependencySync` is not `"off"`.
3. Read the server log. A failed sync shows a warning, and a good sync logs how many libraries and sources jars it found.

## Where is the log?

The server sends its log through the Language Server Protocol, so your editor shows it. In Neovim, run `:LspLog`. In other editors, look for the "output" or "log" view of the language server.

## The editor does not start the server

Run `which javak-lsp` in a terminal. The installer puts the binary in `~/.local/bin`. If that folder is not on your `PATH`, give the full path in your editor settings, or install with `--prefix /usr/local`.

## Debugging does not start

The server needs `javak-debug-server.jar` and a built project. See [Debugging](debugging.md).

## Still stuck?

Open an issue on GitHub. Include the editor, your OS, the Java version and the log.
