---
name: language-spec
description: The skill of the `spec-reader` agent. Find the rule in the Java Language Specification or the Kotlin specification that controls a language construct, and every construct that the same rule covers. No other agent uses this skill. Developer and QA start `spec-reader` and use its report.
---

# Read the language rule

Only the `spec-reader` agent uses this skill. `developer` and `qa` start `spec-reader` and use its report (see `.agents/developer.md` and `.agents/qa.md`).

A bug report or a failing case shows one shape of code. The language rule behind it usually covers more shapes. If javak handles only the shape that the bug shows, the other shapes stay broken. So the report gives the rule and all the shapes that it covers.

The specifications:

- Java: The Java Language Specification, Java SE 25 Edition (JLS), at https://docs.oracle.com/javase/specs/jls/se25/html/index.html. It matches the JDK 25 that the harness uses.
- Kotlin: the Kotlin specification, version 1.9-rfc+0.1, at https://kotlinlang.org/spec/. It does not describe the features that came after Kotlin 1.9. For those, read the KEEP proposal of the feature at https://github.com/Kotlin/KEEP.

`references/index.md` maps each language area to its sections, with the URLs.

## Steps

1. Name the construct in words of the specification. For example: "the scope of an exception parameter", not "hover on `e` fails".
2. Find the section in `references/index.md`. Read the section itself on the web. Do not work from memory.
3. Copy the sentences that decide the behavior, unchanged. Keep the section number and the URL with them.
4. Write the rule in general form, in one or two sentences.
5. List the rule class. These are all the constructs that the same rule covers, each with its section. For example, JLS 6.3 gives the scope of each kind of local declaration: local variables, method and constructor parameters, lambda parameters, exception parameters, resources of a `try` statement and pattern variables. The construct in the prompt is one item of the list.
6. For each item, give a small code sample in the language of the prompt.

## When the specification does not decide

1. If the construct is newer than the specification, read the JEP (https://openjdk.org/jeps/0) or the KEEP proposal of the feature.
2. Compile a small sample with `javac` or `kotlinc` in a temporary directory outside the repository. The compilers decide what is valid and what a name resolves to.
3. If the behavior is not a language rule, but only a choice of the server (for example, the text of a hover), say "not a language rule" in the report.
4. If it is still not clear, say "not decided" and list the sources that you read. Do not guess.

## Report

```
construct:   <the construct in words of the specification>
sections:    <number, title, URL> for each section
quotes:      <the sentences that decide, unchanged, with the section number>
rule:        <the rule in general form>
rule class:  <each construct that the rule covers, with its section and a code sample>
compiled:    <the samples that you compiled, and the result>, or "none"
not decided: <what the specification does not decide, and the sources that you read>, or "none"
```
