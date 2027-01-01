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
1.63 needs Java 25. The variables the benchmark reads are listed in
`src/integrationtest/benchmark/mod.rs`.

### Benchmark

The `benchmark` workflow runs every hour, once for Java (against jdtls) and
once for Kotlin (against the Kotlin LSP), each time with a new random seed.
It does not run on pull requests. A run does three things:

1. It writes `scores.json`: for each request, how many answers agree with
   the other server. The `publish` job keeps the best percentage of each
   request in `docs/benchmark-scores.json` and rewrites the feature table
   in the README (`scripts/update-feature-scores.py`). The same step writes the list of tested projects under the table, from the projects of the latest run. A request counts
   only when the run asked at least 10 questions of it.
2. It opens one GitHub issue for each `P0` or `P1` request whose answers
   differ, labeled `benchmark`, the priority and the language. If an open
   issue with the same title exists, the run replaces its text. A closed
   issue stays closed until a later run finds the request different again.
3. It keeps the recordings and the report as the `benchmark` artifact.

To run it by hand, use the `benchmark` workflow's "Run workflow" button. It
takes the project names (`repos`) and a seed to replay.
