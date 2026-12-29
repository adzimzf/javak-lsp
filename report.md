# qa-03 report
- Removed `(pending)` from the 4 enum values() cases.
- Added `property_of_a_lambda_parameter_over_an_enum_entries_property.case`, recorded from the Kotlin LSP (same answer as the values() case).
- javak-lsp answers `null` for the `entries` case, so it is marked `(pending)`. Needs a Developer fix: `Enum.entries` receiver type is not resolved for lambda parameters.
- Check: `just integration kotlin::definition` and `just lint` pass.
