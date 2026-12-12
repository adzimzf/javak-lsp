# javak-lsp tasks. `just --list` shows them.

benchmark_test := "integrationtest::benchmark::javak_answers_what_jdtls_answers_on_real_projects"

# Unit tests.
test:
    cargo test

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
#   just jdtls "" jdtls 1           only the cases with no `//= jdtls` block yet
#
# `git diff src/integrationtest/cases` is the report.
# Records what jdtls answers each Java case, under `//= jdtls`.
jdtls only="" cmd="jdtls" skip="0":
    JDTLS_CMD="{{cmd}}" COMPAT_ONLY="{{only}}" COMPAT_SKIP_RECORDED="{{skip}}" \
        cargo test --lib compat -- --ignored --nocapture

#   just kotlin                                    every Kotlin case
#   just kotlin definition                         only the cases whose path contains it
#   just kotlin "" "/path/to/kotlin-lsp --stdio"
#   just kotlin "" "kotlin-lsp --stdio" 1          only the cases with no `//= kotlinlsp` block yet
#
# Records what the Kotlin LSP answers each Kotlin case, under `//= kotlinlsp`.
kotlin only="" cmd="kotlin-lsp --stdio" skip="0":
    KOTLIN_LSP_CMD="{{cmd}}" COMPAT_ONLY="{{only}}" COMPAT_SKIP_RECORDED="{{skip}}" \
        cargo test --lib compat -- --ignored --nocapture
