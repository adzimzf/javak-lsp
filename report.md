# dev-18 report (not finished: replay not checked)

Root cause (part 1): the real kotlin-compiler-embeddable jar has Kotlin classes, so `stubs::read_classes` returns None (src/dependency_sync/stubs.rs, "Stubbed::Kotlin") and the jar goes to the Vineflower decompiler (decompile.rs `decompile_jar`). Vineflower fails on `containers/UtilKt` ("Couldn't find method remove") and loses extension receivers. The facade stubs of dev-06 were only used on the non-Kotlin path.
Fix: `stubs::kotlin_facade_sources` + `decompile::write_facades` write facade `.kt` from the metadata over the decompiled output before packaging. Cache name now has DECOMPILED_FORMAT (decompile.rs output_name) so old decompiled jars are not reused. Unit test: kotlin_stubs::tests::the_facades_of_a_kotlin_library_are_written_from_the_metadata.
Part 2 (KDoc `[Iterable.filter]` plain): kdoc.rs `reference()`/`same_library`: a library KDoc reference to a declaration of another library is now plain (hypothesis: kotlin-lsp does not link across libraries; same as its workspace->library rule). NOT verified against kotlin-lsp.
Checks: just lint ok; just integration kotlin::completion ok.
Left: the replay (just benchmark-kotlin konsist 960581857) prints diffs only at the end and takes over 20 min here (two runs: one killed at 96/102, one stopped at 99/107). Request 166:20 is unverified. Run it with no other worker running.
