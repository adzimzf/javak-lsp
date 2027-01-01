# Configuration

The editor sends these settings to javak-lsp as `initializationOptions` when it starts the server. Every setting is optional.

```json
{
  "dependencySync": "auto",
  "javaHome": "/path/to/jdk",
  "indexingOptions": { "decompileLibraries": "onDemand" }
}
```

| Setting | Values | Default | What it does |
| --- | --- | --- | --- |
| `dependencySync` | `"auto"`, `"off"` | `"auto"` | `"auto"` asks Gradle or Maven for the dependencies and their sources jars. It runs again when a build file changes. `"off"` never runs the build tool. The server still reads the libraries of the last sync and the sources of the platform. |
| `javaHome` | path to a JDK | found on the machine | The JDK whose `src.zip` the server reads. Without it, the server looks at `$JAVA_HOME`, the `java` on the `PATH`, the login shell's `JAVA_HOME`, then the usual install places. |
| `indexingOptions.decompileLibraries` | `"onDemand"`, `"eager"`, `"off"` | `"onDemand"` | What the server does for a library that has no sources jar. `true` means `"onDemand"`. `false` means `"off"`. |

`decompileLibraries`:

- `"onDemand"` reads the declarations from the class files. Go to definition decompiles the one class that you open.
- `"eager"` decompiles every such library once, in the background. Find references then reaches into library bodies.
- `"off"` does neither. Such classes are unknown.

See [How javak-lsp works](how-it-works.md#libraries) for the details.

## Environment variables

| Variable | What it does |
| --- | --- |
| `JAVA_HOME` | The JDK to use when `javaHome` is not set. |
| `JAVAK_LSP_DEBUG_SERVER_JAR` | The path of `javak-debug-server.jar`. See [Debugging](debugging.md). |
| `JAVAK_LSP_PREFIX` | The install prefix that `scripts/install.sh` uses. |
