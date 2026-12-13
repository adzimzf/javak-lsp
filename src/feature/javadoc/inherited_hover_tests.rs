use super::*;

fn markdown(comment: &str) -> String {
    javadoc_markdown(comment, &Unresolved, None)
}

#[test]
fn a_type_in_a_code_tag_keeps_its_case() {
    assert_eq!(
        markdown("/** A {@code Collection<E>}. */"),
        "A `Collection<E>`."
    );
}

#[test]
fn first_and_second_level_headings_are_underlined() {
    assert_eq!(
        markdown("/**\n * One.\n * <h2><a id=\"view\">View Collections</a></h2>\n * Two.\n */"),
        "One.\n\nView Collections\n----------------\n\nTwo."
    );
}

#[test]
fn an_entity_is_the_character_and_an_anchor_of_the_page_its_text() {
    assert_eq!(
        markdown("/** A &mdash; <a href=\"#x\">b</a>. */"),
        "A \u{2014} b."
    );
}

#[test]
fn a_literal_of_plain_words_is_the_words() {
    assert_eq!(
        markdown("/** Alphabet {@literal No. 1}, also. */"),
        "Alphabet No. 1, also."
    );
}

#[test]
fn a_literal_arrow_is_escaped() {
    assert_eq!(
        markdown("/** name {@literal ->} value */"),
        "name -\\> value"
    );
}

/// jdtls's converter joins the lines of a citation, as it does those
/// of text in no paragraph.
#[test]
fn a_citation_has_its_lines_joined() {
    assert_eq!(
        markdown(
            "/**\n * Intro.\n * <p>From Warren's <cite>Hacker's\n * Delight</cite>, (Addison\n * Wesley).\n */"
        ),
        "Intro.\n\nFrom Warren's Hacker's Delight, (Addison\nWesley)."
    );
}

#[test]
fn a_list_ends_its_paragraph() {
    assert_eq!(
        markdown("/**\n * Until:\n * <ul>\n * <li> One,\n * <li> Two.\n * </ul> Then three.\n */"),
        "Until:\n\n* One,\n* Two.\n\nThen three."
    );
}

#[test]
fn what_the_signature_declares_is_listed_bare() {
    let names = vec!["max".to_owned()];
    let thrown = vec!["IOException".to_owned()];
    assert_eq!(
        javadoc_markdown_of_method(
            "/** Reads. */",
            &Unresolved,
            None,
            &[],
            &names,
            &thrown,
            true
        ),
        "Reads.\n\n* **Parameters:**\n  * **max**\n* **Throws:**\n  * **IOException**"
    );
}

#[test]
fn deprecated_comes_first_and_the_description_keeps_its_lines() {
    assert_eq!(
        markdown("/**\n * One\n * two.\n * @deprecated use it\n */"),
        "**Deprecated.** *use it*\n\nOne\ntwo."
    );
}

/// jdtls lists a type parameter the comment says nothing of after
/// those it documents, as it does a parameter.
#[test]
fn a_type_parameter_with_nothing_said_is_listed_bare() {
    let types = vec!["K".to_owned(), "V".to_owned()];
    let names = vec!["key".to_owned()];
    assert_eq!(
        javadoc_markdown_of_method(
            "/**\n * Gets.\n * @param <V> the value\n * @return it\n */",
            &Unresolved,
            None,
            &types,
            &names,
            &[],
            true
        ),
        "Gets.\n\n* **Type Parameters:**\n  * **\\<V\\>** the value\n\n  <!-- -->\n\n  * **\\<K\\>**\n* **Parameters:**\n  * **key**\n* **Returns:**\n  * it"
    );
    // Type parameters alone do not make jdtls list the tags.
    assert_eq!(
        javadoc_markdown_of_method("/** Gets. */", &Unresolved, None, &types, &[], &[], true),
        "Gets."
    );
}

/// Below Java 18 (`Class.forName` hovered in a Java 8 project), a
/// snippet is text, run together or kept on its lines as the text
/// around it is, and the `@throws` after it have no name: as text,
/// ` - ` after their first line, the exception the method declares
/// listed again on its own.
#[test]
fn below_java_18_a_snippet_is_text_and_the_throws_after_it_have_no_name() {
    let comment = "/**\n * Is equivalent to:\n *\n * {@snippet lang=\"java\" :\n * forName(name)\n * }\n *\n * <p> For example:\n *\n * {@snippet lang=\"java\" :\n * Class<?> t = forName(\"T\");\n * }\n * <p>\n * Done.\n *\n * @param name the name\n * @throws LinkageError if the linkage fails\n * @throws ExceptionInInitializerError if it\n *         fails\n * @throws ClassNotFoundException if absent\n */";
    let names = vec!["name".to_owned()];
    let thrown = vec!["ClassNotFoundException".to_owned()];
    assert_eq!(
        javadoc_markdown_of_method(comment, &Unresolved, None, &[], &names, &thrown, false),
        "Is equivalent to: {@snippet lang=\"java\" : forName(name) }\n\nFor example:\n\n{@snippet lang=\"java\" :\nClass t = forName(\"T\");\n}\n\n\nDone.\n\n* **Parameters:**\n  * **name** the name\n* **Throws:**\n  * LinkageError if the linkage fails\n  * ExceptionInInitializerError if it - fails\n  * ClassNotFoundException if absent\n  * **ClassNotFoundException**"
    );
    // From Java 18 the snippet is code and the names are read.
    let read = javadoc_markdown_of_method(comment, &Unresolved, None, &[], &names, &thrown, true);
    assert!(
        read.contains("* **ClassNotFoundException** - if absent"),
        "{read}"
    );
    assert!(!read.contains("{@snippet"), "{read}");
}

/// Below Java 18 the `}` that closes the last snippet of a description
/// is not part of the text (`ByteBuffer.get(byte[])`).
#[test]
fn below_java_18_the_closing_brace_of_a_last_snippet_is_dropped() {
    let comment = "/**\n * Same as\n *\n * {@snippet lang=java :\n *     src.get(a, 0, a.length)\n * }\n *\n * @param dst the array\n */";
    let names = vec!["dst".to_owned()];
    assert_eq!(
        javadoc_markdown_of_method(comment, &Unresolved, None, &[], &names, &[], false),
        "Same as {@snippet lang=java : src.get(a, 0, a.length)\n\n* **Parameters:**\n  * **dst** the array"
    );
}

/// A `<blockquote>` whose text starts on the next line is quoted, its
/// paragraphs apart by a quoted blank line, and a `<li><p>` is a loose
/// item with its lines indented.
#[test]
fn a_blockquote_in_block_layout_is_quoted_and_a_loose_item_is_indented() {
    let comment = "/**\n * Has:\n * <blockquote>\n *   <p> One\n *   {@link\n *   Name}. </p>\n *   <p> Two. </p>\n * </blockquote>\n * <h2> Items </h2>\n * <ul>\n *   <li><p> First\n *   line. </p></li>\n *   <li><p> Second. </p></li>\n * </ul>\n */";
    assert_eq!(
        markdown(comment),
        "Has:\n\n> One\n> `Name`.\n>\n> Two.\n\nItems\n-----\n\n* First\n  line.\n\n* Second."
    );
}

/// A `@throws` before the snippet keeps its name.
#[test]
fn a_throws_before_a_snippet_keeps_its_name() {
    let comment =
        "/**\n * Reads.\n * @throws LinkageError if {@snippet : x}\n * @throws Error if bad\n */";
    assert_eq!(
        javadoc_markdown_of_method(comment, &Unresolved, None, &[], &[], &[], false),
        "Reads.\n\n* **Throws:**\n  * **LinkageError** - if {@snippet : x}\n  * Error if bad"
    );
}

/// jsoup, which jdtls reads the HTML with, drops a `<?…>` as a bogus
/// comment.
#[test]
fn a_question_mark_tag_is_dropped() {
    assert_eq!(
        markdown("/** A <code>List</code> of Class<?> values. */"),
        "A `List` of Class values."
    );
    assert_eq!(
        markdown("/** A {@code Class<?>} value. */"),
        "A `Class<?>` value."
    );
}

#[test]
fn two_parameters_with_nothing_said_are_lists_of_their_own() {
    let names = vec!["in".to_owned(), "max".to_owned()];
    assert_eq!(
        javadoc_markdown_of_method("/** Reads. */", &Unresolved, None, &[], &names, &[], true),
        "Reads.\n\n* **Parameters:**\n  * **in**\n\n  <!-- -->\n\n  * **max**"
    );
}

#[test]
fn text_after_a_closed_paragraph_starts_on_the_next_line() {
    assert_eq!(
        markdown(
            "/**\n * Intro.\n * <p>\n * Key with <code><b>abs:</b></code>,\n * use it.\n * </p>\n * E.g.:\n * <blockquote><code>a.attr(\"x\");</code></blockquote>\n */"
        ),
        "Intro.\n\n\nKey with **abs:**,\nuse it.\nE.g.: `a.attr(\"x\");`"
    );
}

#[test]
fn code_keeps_the_spaces_it_starts_with() {
    assert_eq!(
        markdown("/** To {@code 0} to\n * {@link #length()}{@code  - 1}. */"),
        "To `0` to length()` - 1`."
    );
}

#[test]
fn a_tag_with_attributes_is_the_tag() {
    assert_eq!(
        html_to_markdown("<p id=\"x\">One\ntwo <tt>three</tt>"),
        "One\ntwo `three`"
    );
}

#[test]
fn a_quote_after_a_blank_line_has_no_line_of_its_own_and_its_links_are_words() {
    let comment = "/**\n * Is thus\n *\n * <blockquote><pre>\n * Pattern.{@link #compile compile}(\"a\");</pre></blockquote>\n */";
    assert_eq!(
        markdown(comment),
        "Is thus\n\n> ```\n>  Pattern.compile(\"a\");\n> ```"
    );
}

#[test]
fn small_text_is_the_text() {
    assert_eq!(
        markdown("/** A (<small>HYPHEN-MINUS</small>). */"),
        "A (HYPHEN-MINUS)."
    );
}

#[test]
fn a_blank_line_inside_a_paragraph_stays_and_a_heading_after_one_has_a_line_more() {
    let comment =
        "/**\n * <p> One\n * two.\n *\n * Three.\n *\n *\n * <h2>Names</h2>\n * Text.\n */";
    assert_eq!(
        markdown(comment),
        "One\ntwo.\n\nThree.\n\n\nNames\n-----\n\nText."
    );
}

#[test]
fn a_br_is_a_hard_break_and_keeps_the_lines_of_its_paragraph() {
    let comment = "/**\n * Intro.\n * <p>\n * Pattern: <br>\n * 1. One<br>\n * 2. Two\n * wraps <br>\n * 3. Three\n */";
    assert_eq!(
        markdown(comment),
        "Intro.\n\n\nPattern:   \n\n1. One  \n\n2. Two\nwraps   \n\n3. Three"
    );
}

#[test]
fn an_override_shows_its_own_names_with_what_the_overridden_says_at_their_places() {
    let comment =
        "/**\n * Visits.\n * @param node the node\n * @throws IOException on failure\n */";
    let names = [("n".to_owned(), "node".to_owned())];
    assert_eq!(
        javadoc_inherited(
            comment,
            &Unresolved,
            None,
            &names,
            &["IOException".to_owned()],
            false
        ),
        "Visits.\n\n* **Parameters:**\n  * **n** the node\n* **Throws:**\n  * **IOException** - on failure"
    );
}
