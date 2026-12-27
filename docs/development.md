# Development

## Layout

Each layer keeps what is particular to a language in a `java` and a `kotlin`
module behind an interface of its own:

| Layer | Interface | Per language |
| --- | --- | --- |
| `src/parser` | `Syntax` | parsing, outline, folds; Kotlin is lowered to the Java-shaped tree the features read (Java's outline is jdtls's, built in `src/feature/outline.rs`; its folds are jdtls's, in `src/parser/java/folds.rs`) |
| `src/feature` | `LanguageFeatures` | how signatures are written, keywords, what a reference includes |
| `src/indexer` | `SourceLayout` | source roots, what a library source file declares |
| `src/backend` | `LanguageProtocol` | the protocol's language ids |


## Tests

```sh
cargo test                                   # unit tests
INTEGRATION=1 cargo test --lib integrationtest   # every case under src/integrationtest/cases
just benchmark                                  # javak-lsp vs jdtls on real projects
just benchmark jsoup                            # one project
just benchmark "" random                        # random questions; the seed is printed
just benchmark jsoup 42                         # replay seed 42 exactly
just benchmark-quick                            # reuse jdtls's recorded answers
```

`just benchmark` clones the projects listed in
`src/integrationtest/benchmark/catalog.rs`, fetches their libraries with Maven
or Gradle, asks jdtls questions chosen from their code (navigation, hover,
references, rename, hierarchies, outline, folding, semantic tokens,
formatting, and completion and diagnostics after an edit), asks javak-lsp
the same about a clean copy, and shows only the answers that differ.
Recordings and `report.md` are written to `target/jdtls-compat`. jdtls is
`$JDTLS_CMD`, the `jdtls` on the `PATH`, or a milestone downloaded into
`~/.cache/javak-lsp/jdtls`. `$JAVA_HOME` must name a JDK with its full
`lib/src.zip` (on Ubuntu: `apt-get install openjdk-25-source`); without the
JDK sources javak-lsp cannot see JDK types and every answer that needs one
shows up as a difference, so the benchmark stops before it starts. jdtls
1.63 needs Java 25. The `jdtls compat` workflow runs the same on
every pull request and keeps one comment on it up to date with the result;
the variables it reads are listed in `src/integrationtest/benchmark/mod.rs`.
