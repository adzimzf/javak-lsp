# javak-lsp tasks. `just --list` shows them.

benchmark_test := "integrationtest::benchmark::javak_answers_what_jdtls_answers_on_real_projects"

# Unit tests.
test:
    cargo test

# Architecture linter (rules: ARCHITECTURE.md). Developer and QA run it before
# they finish; CI runs it on every pull request. Each check prints what breaks
# it, all three run, and any failure fails the recipe.
lint:
    #!/usr/bin/env bash
    set -uo pipefail
    max_lines=1500
    max_named=5
    failed=0

    echo "== clippy: no warning"
    cargo clippy --all-targets -- -D warnings || failed=1

    echo "== max-lines: no .rs file over $max_lines lines"
    long=$(find src -name '*.rs' -print0 | xargs -0 wc -l | awk -v max="$max_lines" '$2 != "total" && $1 > max')
    if [ -n "$long" ]; then echo "$long"; failed=1; fi

    # Only language.rs, interop/, java/ and kotlin/ modules, and test code may
    # name a language freely. Any other file may name one at most max_named
    # times; past that, call a trait method. A file's tests start at its first
    # #[cfg(test)]; comment lines do not count.
    echo "== language: at most $max_named Language::Java / Language::Kotlin per file outside the allowlist"
    named=$(find src -name '*.rs' \
            -not -path 'src/language.rs' \
            -not -path 'src/integrationtest/*' \
            -not -path 'src/interop/*' \
            -not -path '*/java/*' -not -path '*/kotlin/*' \
            -not -name 'tests.rs' -not -name '*_tests.rs' -print0 |
        xargs -0 awk -v max="$max_named" '
            FNR == 1 { skip = 0; n = 0 }
            /^[[:space:]]*#\[cfg\(test\)\]/ { skip = 1 }
            !skip && !/^[[:space:]]*\/\// && /Language::(Java|Kotlin)/ {
                n++
                if (n == max + 1) print FILENAME ": more than " max " uses, first past the limit at line " FNR ": " $0
            }')
    if [ -n "$named" ]; then echo "$named"; failed=1; fi

    if [ "$failed" -ne 0 ]; then echo "linter failed"; exit 1; fi
    echo "linter ok"

#   just integration                                          run all test cases
#   just integration java                                     run all java test cases
#   just integration java::completion                         run all java completion test cases
#   just integration java::completion::additional_text_edit   run one case
# run integration test
integration cases="":
    #!/usr/bin/env bash
    set -euo pipefail
    suite="{{cases}}"; only=""
    if [[ "$suite" == *::*::* ]]; then only="${suite##*::}"; suite="${suite%::*}"; fi
    INTEGRATION=1 CASE_ONLY="$only" cargo test --lib "integrationtest::cases::$suite"

#   just perf                 this checkout against the main it started from
#   just perf <commit>        against another commit
#
# About a minute after the builds; the first run also builds main. Uncommitted
# changes count. Fails when a row is over its limit or was not measured. Needs
# Linux and valgrind. Run nothing else at the same time: the times are real time.
#
# Speed, memory and CPU of this checkout against main.
perf base="origin/main":
    #!/usr/bin/env bash
    set -euo pipefail
    for tool in valgrind vgdb; do
        command -v "$tool" >/dev/null || { echo "just perf needs $tool: install valgrind"; exit 1; }
    done
    if [ "{{base}}" = "origin/main" ]; then
        git fetch --quiet origin main || echo "note: main was not fetched, the last known origin/main is used"
    fi
    # The commit this checkout started from, so that what main got since then
    # does not count as a difference of this change.
    commit=$(git merge-base "{{base}}" HEAD)
    root="$PWD/target/perf-main"
    main="$root/javak-lsp-$commit"
    if [ ! -x "$main" ]; then
        echo "== build main ($commit)"
        rm -rf "$root/src"
        mkdir -p "$root/src"
        # -m: the files get the time of now. Cargo compares times, and would
        # else take the build of another commit for this one.
        git archive "$commit" | tar -x -m -C "$root/src"
        (cd "$root/src" && CARGO_TARGET_DIR="$root/build" cargo build --release --locked)
        rm -f "$root"/javak-lsp-*
        cp "$root/build/release/javak-lsp" "$main.new"
        mv "$main.new" "$main"
    fi
    echo "== build the change"
    cargo build --release
    cargo test --lib --no-run
    echo "== compare with main ($commit)"
    JAVAK_PERF=1 JAVAK_PERF_MAIN="$main" JAVAK_PERF_CHANGE="$PWD/target/release/javak-lsp" \
        cargo test --quiet --lib integrationtest::perf::a_change_costs_no_more_than_main -- --exact --nocapture

#   just benchmark                  every project, evenly spaced questions
#   just benchmark jsoup,javapoet   only those projects
#   just benchmark "" random        random questions; the seed is printed
#   just benchmark jsoup 42         replay the random questions of seed 42
#   just benchmark "" "" P0         only P0 requests (P0,P1 for several; default all)
#
# javak-lsp vs jdtls on real Java projects; only the answers that differ are shown.
# Needs JAVA_HOME at a JDK 25 with its full lib/src.zip (Ubuntu: openjdk-25-source).
benchmark repos="" seed="" priority="":
    cargo build --release
    JDTLS_COMPAT=1 JDTLS_COMPAT_LANGUAGE=java JDTLS_COMPAT_REPOS="{{repos}}" JDTLS_COMPAT_SEED="{{seed}}" JDTLS_COMPAT_PRIORITY="{{priority}}" \
        cargo test --release --lib {{benchmark_test}} -- --nocapture --test-threads=1

# The same, asking jdtls again only when the project or the questions changed.
benchmark-quick repos="" seed="" priority="":
    cargo build --release
    JDTLS_COMPAT=1 JDTLS_COMPAT_LANGUAGE=java JDTLS_COMPAT_REUSE=1 JDTLS_COMPAT_REPOS="{{repos}}" JDTLS_COMPAT_SEED="{{seed}}" JDTLS_COMPAT_PRIORITY="{{priority}}" \
        cargo test --release --lib {{benchmark_test}} -- --nocapture --test-threads=1

#   just benchmark-kotlin                 every Kotlin project
#   just benchmark-kotlin strikt 42       one project, the questions of seed 42
#   just benchmark-kotlin strikt 42  P0   one project, the questions of seed 42
#
# javak-lsp vs the JetBrains Kotlin LSP on real Kotlin projects (jdtls does not
# read Kotlin). The Kotlin LSP is downloaded once into ~/.cache/javak-lsp, or
# KOTLIN_LSP_CMD names it. Needs JAVA_HOME at a JDK with its full lib/src.zip.
benchmark-kotlin repos="" seed="" priority="":
    cargo build --release
    JDTLS_COMPAT=1 JDTLS_COMPAT_LANGUAGE=kotlin JDTLS_COMPAT_REPOS="{{repos}}" JDTLS_COMPAT_SEED="{{seed}}" JDTLS_COMPAT_PRIORITY="{{priority}}" \
        cargo test --release --lib {{benchmark_test}} -- --nocapture --test-threads=1

#   just jdtls                      every Java case
#   just jdtls definition           only the cases whose path contains it
#   just jdtls definition pinned 1  only the cases with no `//= jdtls` block yet
#
# `pinned` is the jdtls of `src/integrationtest/versions.toml`, downloaded and
# checked by SHA-256. Another command needs ALLOW_UNPINNED=1. JAVA_HOME must
# hold the same JDK sources as `src/integrationtest/jdk` (checked).
#
# `git diff src/integrationtest/cases` is the report.
# Records what jdtls answers each Java case, under `//= jdtls`.
jdtls only="" cmd="pinned" skip="0":
    JDTLS_CMD="{{cmd}}" COMPAT_ONLY="{{only}}" COMPAT_SKIP_RECORDED="{{skip}}" \
        cargo test --lib compat -- --ignored --nocapture

#   just kotlin                                    every Kotlin case
#   just kotlin definition                         only the cases whose path contains it
#   just kotlin "" "/path/to/kotlin-lsp --stdio"   (needs ALLOW_UNPINNED=1)
#   just kotlin "" pinned 1                        only the cases with no `//= kotlinlsp` block yet
#
# Records what the Kotlin LSP answers each Kotlin case, under `//= kotlinlsp`.
kotlin only="" cmd="pinned" skip="0":
    KOTLIN_LSP_CMD="{{cmd}}" COMPAT_ONLY="{{only}}" COMPAT_SKIP_RECORDED="{{skip}}" \
        cargo test --lib compat -- --ignored --nocapture
