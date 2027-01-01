use super::{
    Resolve, Unresolved, html_to_markdown, javadoc_inherited, javadoc_markdown, javadoc_summary,
};

/// Every `{@link}` target is a place of the library.
struct Library;

impl Resolve for Library {
    fn link(&self, target: &str) -> Option<String> {
        Some(format!(
            "<library>/java.base/{}.java",
            target.split(['#', '(']).next().unwrap_or_default()
        ))
    }

    fn value(&self, _target: &str) -> Option<(String, String)> {
        None
    }

    fn doc_root(&self) -> Option<String> {
        Some("https://docs.example/api".to_owned())
    }
}

fn markdown(comment: &str) -> String {
    javadoc_markdown(comment, &Unresolved, None)
}

#[test]
fn an_ext_link_tag_is_kept_as_written() {
    assert_eq!(
        markdown("/**\n * See {@extLink guide The Guide}.\n */"),
        "See {@extLink guide The Guide}."
    );
}

#[test]
fn a_table_is_written_as_a_markdown_table() {
    // The table of `Charset`, as jdtls renders it: quoted, the dashes
    // two wider than the widest cell, the caption in brackets.
    let comment = "/**\n * Intro.\n *\n * <blockquote><table class=\"striped\" style=\"width:80%\">\n * <caption style=\"display:none\">Standard charsets</caption>\n * <thead>\n * <tr><th scope=\"col\">Charset</th><th scope=\"col\">Description</th></tr>\n * </thead>\n * <tbody>\n * <tr><th scope=\"row\">{@code US-ASCII}</th>\n *     <td>Seven-bit ASCII,\n *         a.k.a. {@code ISO646-US}</td></tr>\n * <tr><th scope=\"row\"><code>ISO-8859-1&nbsp;&nbsp;</code></th>\n *     <td>Latin</td></tr>\n * </tbody>\n * </table></blockquote>\n */";
    assert_eq!(
        markdown(comment),
        "Intro.\n\n> | Charset | Description |\n> |-------------------|-------------------------------------|\n> | **`US-ASCII`** | Seven-bit ASCII, a.k.a. `ISO646-US` |\n> | **`ISO-8859-1 `** | Latin |\n> [Standard charsets]"
    );
}

#[test]
fn a_quoted_pre_block_keeps_its_lines_behind_the_quote() {
    // The comment of `String`, as jdtls 1.63 renders it.
    let comment = "/**\n * For example:\n * <blockquote><pre>\n *     String str = \"abc\";\n * </pre></blockquote><p>\n * is equivalent to:\n */";
    assert_eq!(
        markdown(comment),
        "For example:\n>\n> ```\n>      String str = \"abc\";\n>  \n> ```\n\n\nis equivalent to:"
    );
}

#[test]
fn a_paragraph_alone_on_its_line_is_a_blank_line_more() {
    assert_eq!(
        markdown("/**\n * One.\n * <p>\n * Two. <p>Three.\n */"),
        "One.\n\n\nTwo.\n\nThree."
    );
}

#[test]
fn a_pre_in_a_code_is_fenced_as_written() {
    let comment = "/**\n * E.g.:\n * <code><pre>Jsoup.connect(url)\n * .requestBody(json)\n * .post();</pre></code>\n * If any.\n */";
    assert_eq!(
        markdown(comment),
        "E.g.:\n\n```\nJsoup.connect(url)\n .requestBody(json)\n .post();\n```\n\nIf any."
    );
}

#[test]
fn a_link_to_an_anchor_of_another_page_runs_its_name_into_the_label() {
    // As jdtls 1.64.0 renders them.
    let one_line = "/** One {@linkplain java.lang##wrapperClass wrapper class} end. */";
    assert_eq!(markdown(one_line), "One java.langwrapper class end.");
    let broken = "/**\n * Two {@linkplain\n * java.lang##wrapperClass wrapper class} end.\n */";
    assert_eq!(markdown(broken), "Two \\* java.langwrapper class end.");
    let unlabelled = "/** Five {@linkplain String##x} end. */";
    assert_eq!(markdown(unlabelled), "Five String end.");
    // jdtls on `Class.forName`: the name the anchor starts with goes,
    // what follows it stays.
    let hyphenated = "/** the {@linkplain ClassLoader##binary-name binary name} of it */";
    assert_eq!(
        markdown(hyphenated),
        "the ClassLoader-name binary name of it"
    );
}

#[test]
fn a_link_to_a_dotted_anchor_keeps_what_follows_the_dot() {
    let comment = "/**\n * Is {@link ##stdout.encoding stdout.encoding}.\n * @see ##stdout.encoding stdout.encoding\n */";
    assert_eq!(
        markdown(comment),
        "Is .encoding stdout.encoding.\n\n* **See Also:**\n  * .encoding stdout.encoding"
    );
}

#[test]
fn a_tag_in_capitals_is_the_same_tag() {
    assert_eq!(
        html_to_markdown("Classes use:\n<PRE>\n Object readResolve();\n</PRE><P>\nMore."),
        "Classes use:\n\n```\n Object readResolve();\n\n```\n\n\nMore."
    );
}

#[test]
fn a_pre_block_is_fenced_on_lines_of_its_own() {
    assert_eq!(
        html_to_markdown("Use it so: <pre>\n  List&lt;String&gt; names;\n</pre> and done."),
        "Use it so:\n\n```\n  List<String> names;\n\n```\n\nand done."
    );
}

#[test]
fn a_paragraph_keeps_its_lines_and_loose_text_is_joined() {
    assert_eq!(
        html_to_markdown("One line\nand the next.\n<p> A paragraph\nof two lines."),
        "One line and the next.\n\nA paragraph\nof two lines."
    );
}

#[test]
fn a_unicode_escape_is_read_and_a_backslash_escaped() {
    let comment = "/**\n * Returns {@code \"T\\u005Cu0130\"}, where '\\u005Cu0130' is I.\n */";
    assert_eq!(
        markdown(comment),
        "Returns `\"T\\u0130\"`, where '\\\\u0130' is I."
    );
}

#[test]
fn a_star_and_a_backtick_of_the_text_are_escaped() {
    assert_eq!(
        markdown("/**\n * Spaces * width, `{@code @}', {@code a * b}.\n */"),
        "Spaces \\* width, \\``@`', `a * b`."
    );
}

#[test]
fn a_heading_and_an_anchor_are_markdown() {
    assert_eq!(
        html_to_markdown("<h4><a id=\"x\">Special</a></h4>\nText <a href=\"u\">there</a>."),
        "#### Special\n\nText [there](u)."
    );
}

#[test]
fn an_anchor_is_read_in_capitals_and_an_address_is_written_bare() {
    let comment = "/**\n * <p>\n * See <A HREF=\"http://w/\"> http://w/</A> and\n * <A HREF=\"http://i/\"> RFC 2818 </A>\n * for\n */";
    assert_eq!(
        markdown(comment),
        "See <http://w/> and\n[RFC 2818](http://i/)\nfor"
    );
}

#[test]
fn a_link_keeps_its_line_break_but_not_the_margin_after_it() {
    let comment = "/**\n * The <a href=\"C.html#u\">Unicode\n * code units</a> in it.\n */";
    assert_eq!(
        markdown(comment),
        "The [Unicode\ncode units](C.html#u) in it."
    );
}

#[test]
fn a_non_breaking_space_is_a_space() {
    assert_eq!(
        markdown("/**\n * operator (&nbsp;+&nbsp;), and\n */"),
        "operator ( + ), and"
    );
}

#[test]
fn emphasis_is_spaced_from_the_punctuation_after_it() {
    let comment = "/**\n * Is <em>notified</em> or <em>interrupted</em>.\n * By default <b>true</b>, and <i>n</i>; then.\n * See <i>The Spec</i>.\n * <p>\n * More <i>The Spec</i>. Then.\n */";
    assert_eq!(
        markdown(comment),
        "Is *notified* or *interrupted* . By default **true** , and *n* ; then. See *The Spec* .\n\n\nMore *The Spec* . Then."
    );
}

#[test]
fn a_declaration_opening_written_as_an_entity_is_escaped() {
    assert_eq!(
        markdown(
            "/**\n * The name following &lt;!DOCTYPE is <code>&lt;!x</code>, then &lt;p&gt;.\n */"
        ),
        "The name following \\<!DOCTYPE is `<!x`, then <p>."
    );
}

#[test]
fn markup_in_a_code_tag_is_written_as_it_is() {
    assert_eq!(
        markdown(
            "/**\n * On a {@code <div>} with an empty {@code <p>}, return\n * {@code <p></p>} or {@literal <i>x</i>}.\n */"
        ),
        "On a `<div>` with an empty `<p>`, return `<p></p>` or `<i>x</i>`."
    );
}

#[test]
fn a_citation_is_written_without_its_tags() {
    assert_eq!(
        markdown("/**\n * As defined by <cite>The Spec</cite>. Then.\n */"),
        "As defined by The Spec. Then."
    );
}

#[test]
fn an_anchor_quoted_with_apostrophes_is_a_link() {
    let comment = "/**\n * See <a href='http://x.org/a'>the spec</a>.\n */";
    assert_eq!(markdown(comment), "See [the spec](http://x.org/a).");
}

#[test]
fn text_touching_a_paragraph_end_starts_on_the_next_line() {
    let comment = "/**\n * <p>Is set.</p>.\n */";
    assert_eq!(markdown(comment), "Is set.\n.");
}

#[test]
fn a_full_stop_after_bold_is_spaced_except_in_a_paragraph_element() {
    let comment = "/**\n * Test it. <b>Case insensitive</b>.\n * <p>\n * Names are generally <b>case sensitive</b>. By default for HTML,\n * they are lower-case.\n * </p>\n */";
    assert_eq!(
        markdown(comment),
        "Test it. **Case insensitive** .\n\n\nNames are generally **case sensitive**. By default for HTML,\nthey are lower-case."
    );
}

#[test]
fn a_full_stop_and_bracket_ending_a_paragraph_element_after_emphasis_is_not_spaced() {
    let comment = "/**\n * Opening.\n * <p>\n * Is defined (some call it\n * <i>charset</i> a synonym for <i>coded character set</i>.)\n * <p>\n * Next.\n */";
    assert_eq!(
        markdown(comment),
        "Opening.\n\n\nIs defined (some call it\n*charset* a synonym for *coded character set*.)\n\n\nNext."
    );
}

#[test]
fn the_block_tags_are_lines_one_under_another_after_the_description() {
    let comment = "/**\n * Text.\n * @since 9\n * @uses java.sql.Driver\n * @see String\n * @jls 9.6 Target\n * @moduleGraph\n */";
    assert_eq!(
        markdown(comment),
        "Text.\n\n* **Since:**\n  * 9\n* **Uses:**\n  * java.sql.Driver\n* **See Also:**\n  * `String`\n* **@jls**\n  * 9.6 Target\n* **@moduleGraph**"
    );
}

#[test]
fn a_thrown_type_is_a_link_before_its_description() {
    let comment = "/**\n * Text.\n * @param <T> the type\n * @param in what to read\n * @throws IOException on IO error\n * @apiNote Note.\n * @implSpec Spec.\n * @implNote Notes.\n */";
    assert_eq!(
        javadoc_markdown(comment, &Library, None),
        "Text.\n\n* **Type Parameters:**\n  * **\\<T\\>** the type\n* **Parameters:**\n  * **in** what to read\n* **Throws:**\n  * [IOException](<library>/java.base/IOException.java) - on IO error\n* **API Note:**\n  * Note.\n* **Impl Spec:**\n  * Spec.\n* **Impl Note:**\n  * Notes."
    );
}

#[test]
fn a_reference_with_a_space_in_its_parameters_is_one_target() {
    let comment = "/**\n * Use {@link Foo#padding(int, int) to go} or\n * @see URL#URL(java.net.URL, String)\n */";
    assert_eq!(
        javadoc_markdown(comment, &Library, None),
        "Use [to go](<library>/java.base/Foo.java) or\n\n* **See Also:**\n  * [URL.URL(java.net.URL, String)](<library>/java.base/URL.java)"
    );
}

#[test]
fn an_array_in_a_reference_is_written_with_a_space_and_escaped() {
    assert_eq!(
        javadoc_markdown("/**\n * @see P#println(char[])\n */", &Library, None),
        "* **See Also:**\n  * [P.println(char \\[\\])](<library>/java.base/P.java)"
    );
}

/// jdtls writes the `[]` of an inline link's label as it does a
/// reference's: one backslash each, not escaped again.
#[test]
fn an_array_in_an_inline_link_keeps_its_single_backslashes() {
    assert_eq!(
        javadoc_summary(
            "/** Equivalent to {@link P#println(char[])}. */",
            &Library,
            true
        ),
        "Equivalent to [P.println(char \\[\\])](<library>/java.base/P.java)."
    );
}

/// A `<blockquote>` of text and a `<pre>{@code` goes on the line of the
/// text before it; its code is quoted and indented, with no fence, and
/// the text after it follows on the next line.
#[test]
fn a_code_tag_in_a_quote_is_indented_and_quoted_with_no_fence() {
    let comment = "/**\n * Joins.\n *\n * <blockquote>For example,\n * <pre>{@code\n *     join(\"-\", a);\n *\n *     b();\n * }</pre></blockquote>\n *\n * Done.\n */";
    assert_eq!(
        javadoc_summary(comment, &Unresolved, true),
        "Joins. For example,\n>\n>\n>          join(\"-\", a);\n>\n>          b();\n>      \nDone."
    );
}

#[test]
fn the_doc_root_is_where_the_documentation_is() {
    assert_eq!(
        javadoc_markdown(
            "/**\n * <a href=\"{@docRoot}/java.base/p.html#X\">Collections</a>\n */",
            &Library,
            None
        ),
        "[Collections](https://docs.example/api/java.base/p.html#X)"
    );
}

#[test]
fn a_return_tag_of_the_description_is_also_a_tag() {
    assert_eq!(
        markdown("/**\n * {@return a string}\n *\n * Not null.\n */"),
        "Returns a string. Not null.\n\n* **Returns:**\n  * a string"
    );
}

#[test]
fn what_a_method_overrides_is_said_under_the_description() {
    assert_eq!(
        javadoc_markdown(
            "/**\n * Compares.\n * @return yes\n */",
            &Unresolved,
            Some("**Overrides:** equals(...) in Object")
        ),
        "Compares.  \n**Overrides:** equals(...) in Object\n\n* **Returns:**\n  * yes"
    );
}

#[test]
fn a_method_without_javadoc_shows_the_description_and_its_parameters_of_the_one_it_overrides() {
    let comment = "/**\n * Visits.\n * @param node the node\n * @return ignored\n * @throws IOException no\n */";
    let names = [
        ("node".to_owned(), "node".to_owned()),
        ("depth".to_owned(), "depth".to_owned()),
    ];
    assert_eq!(
        javadoc_inherited(
            comment,
            &Unresolved,
            Some("**Specified by:** head(...) in V"),
            &names,
            &[],
            true
        ),
        "Visits.  \n**Specified by:** head(...) in V\n\n* **Parameters:**\n  * **node** the node\n\n  <!-- -->\n\n  * **depth**\n* **Returns:**"
    );
    assert_eq!(
        javadoc_inherited(comment, &Unresolved, None, &[], &[], false),
        "Visits."
    );
}

#[test]
fn a_tag_jdtls_does_not_know_is_listed_under_its_name() {
    let comment = "/**\n * Text.\n * @since 9\n * @jls 9.6 Target\n * @moduleGraph\n */";
    assert_eq!(
        markdown(comment),
        "Text.\n\n* **Since:**\n  * 9\n* **@jls**\n  * 9.6 Target\n* **@moduleGraph**"
    );
}

#[test]
fn a_snippet_is_lines_each_ended_by_a_line_break() {
    let comment = "/**\n * A program.\n * {@snippet :\n *   say(\"hi\"); // @highlight substring=\"say\"\n *     more();\n * }\n */";
    assert_eq!(
        markdown(comment),
        "A program.\n\n**say**(\"hi\");  \nmore();  \n  \n"
    );
}

#[test]
fn text_after_a_snippet_follows_its_last_line_break() {
    let comment = "/**\n * For example,\n *\n * {@snippet lang=java :\n * in = new R();\n * }\n *\n * will buffer.\n */";
    assert_eq!(
        markdown(comment),
        "For example,\n\nin = new R();  \n  \n\nwill buffer."
    );
}

/// A `<pre>{@code` of a comment with no `*` keeps the indentation of its
/// lines (jsoup `Cleaner.isValidBodyHtml`); a blank last line is five
/// spaces and the `<br />` of the stray `</p>` follows on the next line.
#[test]
fn a_code_tag_of_a_comment_with_no_stars_keeps_its_indentation() {
    let comment = "/**\n     <p>Example:\n     <pre>{@code\n     Document a = b;\n     c(a);\n     }</pre>\n     </p>\n     */";
    assert_eq!(
        markdown(comment),
        "Example:\n\n\n         Document a = b;\n         c(a);\n     \n<br />"
    );
}

#[test]
fn a_jls_tag_and_an_unresolved_value_stay_as_written() {
    // jdtls does not know `{@jls}` and finds no constant for `{@value}`.
    assert_eq!(
        markdown("/**\n * See JLS {@jls 8.8.9}, {@jvms 4.1} and {@value Other#NAME}.\n */"),
        "See JLS {@jls 8.8.9}, {@jvms 4.1} and {@value Other#NAME}."
    );
}

#[test]
fn a_dash_after_an_emphasis_has_a_space_before_it() {
    assert_eq!(markdown("at index <i>m</i>-that is"), "at index *m* -that is");
}

#[test]
fn a_bold_close_after_a_line_break_closes_on_the_text() {
    let comment = "/**\n * Intro.\n *\n * <p><strong>Warning: bad\n * and avoid it.\n * </strong></p>\n *\n * Classes that stay.\n */";
    assert_eq!(
        markdown(comment),
        "Intro.\n\n**Warning: bad\nand avoid it.**\nClasses that stay."
    );
}

#[test]
fn a_bold_keeps_its_line_breaks() {
    // `Enum.name()`.
    assert_eq!(
        markdown("/**\n * Name.\n *\n * <b>Most should use\n * toString.</b>  This is\n * for others.\n */"),
        "Name. **Most should use\ntoString.** This is for others."
    );
}
