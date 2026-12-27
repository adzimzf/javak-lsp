# qa-12 (stopped at the time limit)
Done: draft fixture members_of_a_function_type_of_a_type_parameter_parameter_cut_to_a_prefix.case
(class Cache<T>, parameter `value: (String) -> T`, cursor `value.i$0`). Expectation is only `[]` (pending). NOT finished.
Left: record kotlin-lsp for it, judge the answer, write the real expectation, run the case and `just lint`.
Found: the recorder (COMPAT_SKIP_RECORDED=1) re-records ~25 other cases that lack a kotlinlsp block and takes over 10 min.
Disk filled up because /root/.cache/JetBrains/IntelliJServer/workspaces held 34G; I deleted workspaces older than 30 min.
Better: run the recorder with a way to select only this case (CASE_ONLY did not look like it applies to compat).
