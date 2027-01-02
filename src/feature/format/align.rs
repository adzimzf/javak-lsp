//! A laid-out comment or text block as the whitespace edits that make it so.
//!
//! jdtls changes the whitespace between the words of a comment, not the
//! comment: a comment laid out again is written as one edit per gap whose
//! whitespace differs, the words themselves left where they are.

/// The edits (byte range in `old`, new text) that turn `old` into `new`
/// when they differ in whitespace, and in the `*` that opens a wrapped
/// comment line, only. `None` where they differ in anything else.
///
/// A gap is what lies between two words the two texts share. With
/// `in_text_block` an edit starts at the line break of its gap and keeps the
/// spaces both sides end with, which are text of the block (its indentation
/// past the common one).
pub(super) fn gap_edits(
    old: &str,
    new: &str,
    in_text_block: bool,
) -> Option<Vec<(usize, usize, String)>> {
    let mut edits = Vec::new();
    let mut old_chars = old.char_indices().peekable();
    let mut new_chars = new.char_indices().peekable();
    let (mut old_gap, mut new_gap) = (0, 0);
    let line_comment = old.starts_with("//");
    loop {
        while old_chars.next_if(|(_, c)| c.is_whitespace()).is_some() {}
        while new_chars.next_if(|(_, c)| c.is_whitespace()).is_some() {}
        // A line comment that jdtls wrapped: the new line starts with "//".
        // Those two "/" belong to the gap, so skip them and the space after.
        if let (true, Some(&(at, _))) = (line_comment, new_chars.peek())
            && new[new_gap..at].contains('\n')
            && new[at..].starts_with("//")
        {
            new_chars.next();
            new_chars.next();
            while new_chars.next_if(|(_, c)| c.is_whitespace()).is_some() {}
        }
        let old_at = old_chars.peek().copied();
        let new_at = new_chars.peek().copied();
        match (old_at, new_at) {
            (None, None) => {
                push(
                    &mut edits,
                    old,
                    new,
                    (old_gap, old.len()),
                    (new_gap, new.len()),
                    in_text_block,
                );
                return Some(edits);
            }
            (Some((old_end, a)), Some((new_end, b))) if a == b => {
                push(
                    &mut edits,
                    old,
                    new,
                    (old_gap, old_end),
                    (new_gap, new_end),
                    in_text_block,
                );
                old_chars.next();
                new_chars.next();
                old_gap = old_end + a.len_utf8();
                new_gap = new_end + b.len_utf8();
            }
            // A `*` the layout adds to lead a wrapped line.
            (_, Some((_, '*'))) => {
                new_chars.next();
            }
            // One it takes away.
            (Some((_, '*')), _) => {
                old_chars.next();
            }
            _ => return None,
        }
    }
}

fn push(
    edits: &mut Vec<(usize, usize, String)>,
    old: &str,
    new: &str,
    (old_start, old_end): (usize, usize),
    (new_start, new_end): (usize, usize),
    in_text_block: bool,
) {
    let (mut old_gap, mut new_gap) = (&old[old_start..old_end], &new[new_start..new_end]);
    let mut start = old_start;
    if old_gap == new_gap {
        return;
    }
    if in_text_block {
        // From the line break on, less the spaces both end with.
        if let (Some(a), Some(b)) = (old_gap.find('\n'), new_gap.find('\n')) {
            start += a;
            old_gap = &old_gap[a..];
            new_gap = &new_gap[b..];
        }
        let shared = old_gap
            .bytes()
            .rev()
            .zip(new_gap.bytes().rev())
            .take_while(|(a, b)| a == b && *a == b' ')
            .count();
        old_gap = &old_gap[..old_gap.len() - shared];
        new_gap = &new_gap[..new_gap.len() - shared];
    }
    if old_gap != new_gap {
        edits.push((start, start + old_gap.len(), new_gap.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::gap_edits;

    #[test]
    fn line_comment_wrapped_once_is_one_edit() {
        // "// aaa bbb" -> "// aaa" + newline + indent + "// bbb"
        let edits = gap_edits("// aaa bbb", "// aaa\n    // bbb", false);
        assert_eq!(edits, Some(vec![(6, 7, "\n    // ".to_owned())]));
    }

    #[test]
    fn line_comment_wrapped_twice_is_two_edits() {
        let edits = gap_edits("// aaa bbb ccc", "// aaa\n// bbb\n// ccc", false);
        assert_eq!(
            edits,
            Some(vec![(6, 7, "\n// ".to_owned()), (10, 11, "\n// ".to_owned())])
        );
    }

    #[test]
    fn line_comment_wrapped_with_two_spaces_between_words() {
        // The wrap gap becomes one edit; each other two-space gap becomes one space.
        let edits = gap_edits("// aaa  bbb  ccc", "// aaa\n// bbb ccc", false);
        assert_eq!(
            edits,
            Some(vec![(6, 8, "\n// ".to_owned()), (11, 13, " ".to_owned())])
        );
    }

    #[test]
    fn line_comment_wrapped_before_a_path_is_one_edit() {
        let edits = gap_edits("// aaa /path/to/x", "// aaa\n// /path/to/x", false);
        assert_eq!(edits, Some(vec![(6, 7, "\n// ".to_owned())]));
    }

    #[test]
    fn line_comment_wrapped_before_a_double_slash_word_is_one_edit() {
        let edits = gap_edits("// aaa //x", "// aaa\n// //x", false);
        assert_eq!(edits, Some(vec![(6, 7, "\n// ".to_owned())]));
    }

    #[test]
    fn line_comment_without_wrap_inserts_space_after_slashes() {
        let edits = gap_edits("//word", "// word", false);
        assert_eq!(edits, Some(vec![(2, 2, " ".to_owned())]));
    }
}
