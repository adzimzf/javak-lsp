//! Integration cases written the way rust-analyzer writes its tests: the
//! sources are a fixture with a `$0` cursor, and the expected answer is
//! written beside it — here in the same file, under a `//= expected` line.
//!
//! ```text
//! src/itest/cases/java/definition/method_on_a_parameter.case
//!
//! //- /com/demo/Greeter.java
//! package com.demo;
//! class Greeter { String greet() { return ""; } }
//! //- /com/demo/Main.java
//! package com.demo;
//! class Main { void run(Greeter greeter) { greeter.gr$0eet(); } }
//! //= expected
//! /com/demo/Greeter.java:2:24  class Greeter { String greet() { return ""; } }
//! ```
//!
//! A case talks LSP to a whole server, not to one function, so it covers
//! the same ground as `bench/compare/itest.sh` — without a checkout, a
//! build tool or a JDK. The server is this crate's own, in the test
//! process, and nothing is written to disk ([`server`]). Each case is the
//! smallest program that shows one rule, so a new rule is a new case file
//! and no Rust at all: `cases/<language>/<request>/<name>.case`, where
//! `<language>` is `java` or `kotlin`, or `interop` for a fixture that
//! mixes the two, and `<request>` is the request asked ([`cases`] lists
//! them). One `#[test]` runs a whole directory.
//!
//! A case starts a server of its own, so the suites are off unless asked
//! for: without `INTEGRATION=1` each one prints why it did nothing and
//! passes, and `cargo test` stays a unit-test run.
//!
//! - `INTEGRATION=1 cargo test itest` runs every case.
//! - `INTEGRATION=1 cargo test itest::cases::kotlin::hover` runs one
//!   directory.
//!
//! A case must not depend on which JDK or Kotlin stdlib the machine has.
//! The JDK is the harness's own (`jdk/<major>`): the real sources of the
//! files `jdk/files.txt` lists, cut from the JDK build jdtls was recorded
//! with, one per version; a fixture picks one with `//- jdk: 17` and is
//! otherwise read against JDK 25. A case with Kotlin files also reads the
//! Kotlin stdlib 2.2.20: the real sources of the files
//! `kotlin-stdlib/files.txt` lists, cut from its `-sources.jar` into
//! `kotlin-stdlib/kotlin-stdlib-2.2.20-sources.jar` (`rebuild_kotlin_stdlib`).
//! A case can add a pinned third-party library with a `//- library: <name>`
//! line ([`fixture`], [`library`]). Everything else a case uses it declares.

mod benchmark;
mod cases;
mod cleanup;
mod clock;
mod compat;
mod completion;
mod fixture;
mod library;
mod perf;
mod pins;
mod places;
mod request;
mod server;
mod toolchain;
