use super::html::inline_html_to_markdown;
use super::*;

/// The marks of a table before its layout: where it starts (and whether a
/// quote holds it), and what ends a cell, a cell of a header, a cell that
/// spans more columns, and a row.
pub(super) const TABLE_START: char = '\u{e00a}';
const TABLE_CELL: char = '\u{e00b}';
const TABLE_ROW: char = '\u{e00c}';
const TABLE_SPAN: char = '\u{e00d}';
const TABLE_HEADER: char = '\u{e00f}';
const TABLE_CAPTION: char = '\u{e010}';

/// What is in `table` (between `<table>` and `</table>`), as marks for
/// [`laid_out_tables`]: header rows, body rows (`<th>` bold there), the
/// caption.
pub(super) fn raw_table(table: &str, quoted: bool) -> String {
    let mut out = String::new();
    out.push(TABLE_START);
    out.push(if quoted { 'q' } else { 'p' });
    if let Some(start) = table.find("<caption>") {
        let caption = &table[start + "<caption>".len()..];
        let caption = &caption[..caption.find("</caption>").unwrap_or(caption.len())];
        out.push(TABLE_CAPTION);
        out.push_str(&table_cell_text(caption, false));
        out.push(TABLE_CAPTION);
    }
    let head_end = table.find("</thead>");
    let mut rest = table;
    let mut first = true;
    while let Some(row) = rest.find("<tr") {
        let after = &rest[row..];
        let Some(open_end) = after.find('>') else {
            break;
        };
        let end = after.find("</tr>").unwrap_or(after.len());
        let body = &after[open_end + 1..end.max(open_end + 1)];
        let in_head = head_end.is_some_and(|head| table.len() - rest.len() + row < head)
            || (head_end.is_none() && first);
        first = false;
        let mut cells = body;
        let mut line = String::new();
        while let Some(cell) = ["<th", "<td"]
            .iter()
            .filter_map(|tag| cells.find(tag).map(|at| (at, *tag)))
            .filter(|(at, tag)| {
                cells[at + tag.len()..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace())
            })
            .min()
        {
            let (at, tag) = cell;
            let from = &cells[at..];
            let Some(tag_end) = from.find('>') else { break };
            let attributes = &from[..tag_end];
            let close = format!("</{}>", &tag[1..]);
            let content_end = from.find(&close).unwrap_or(from.len());
            let content = &from[tag_end + 1..content_end.max(tag_end + 1)];
            let bold = tag == "<th" && !in_head;
            let spans = attributes
                .split("colspan=")
                .nth(1)
                .and_then(|value| {
                    value
                        .trim_start_matches(['"', '\''])
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|digits| digits.parse::<usize>().ok())
                })
                .unwrap_or(1);
            line.push_str(&table_cell_text(content, bold));
            for _ in 1..spans {
                line.push(TABLE_SPAN);
            }
            line.push(TABLE_CELL);
            cells = from.get(content_end + close.len()..).unwrap_or_default();
        }
        if in_head {
            line.push(TABLE_HEADER);
        }
        out.push_str(&line);
        out.push(TABLE_ROW);
        rest = &after[end.min(after.len())..];
        if rest.starts_with("</tr>") {
            rest = &rest["</tr>".len()..];
        }
    }
    out
}

/// A table cell as Markdown, on one line.
fn table_cell_text(content: &str, bold: bool) -> String {
    let content = if bold && !content.trim().is_empty() {
        format!("<b>{}</b>", content.trim())
    } else {
        content.to_owned()
    };
    let text = inline_html_to_markdown(&content).join(" ");
    let text = text.replace(['\u{e000}', '\u{e001}'], "");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.replace('|', "\\|")
}

/// The tables of `markdown` (see [`raw_table`]) as Markdown tables: rows of
/// `| cell |`, the dashes under the header as wide as the widest cell of
/// the column and two more, the caption in brackets after it, each line
/// quoted where a quote held the table.
pub(super) fn laid_out_tables(markdown: &str) -> String {
    if !markdown.contains(TABLE_START) {
        return without_link_widths(markdown).0;
    }
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(start) = rest.find(TABLE_START) {
        out.push_str(&rest[..start]);
        let after = &rest[start + TABLE_START.len_utf8()..];
        let quoted = after.starts_with('q');
        let after = &after[1..];
        let end = after
            .rfind(TABLE_ROW)
            .map_or(0, |at| at + TABLE_ROW.len_utf8());
        let (table, tail) = after.split_at(end);
        rest = tail;
        let (caption, table) = match table.strip_prefix(TABLE_CAPTION) {
            Some(inner) => {
                let close = inner.find(TABLE_CAPTION).unwrap_or(inner.len());
                (
                    Some(inner[..close].to_owned()),
                    inner
                        .get(close + TABLE_CAPTION.len_utf8()..)
                        .unwrap_or_default(),
                )
            }
            None => (None, table),
        };
        // A row: its cells (the empty cells of a spanning cell are the
        // marks), and whether it is a header.
        let rows: Vec<(Vec<(String, isize)>, bool)> = table
            .split(TABLE_ROW)
            .filter(|row| !row.is_empty())
            .map(|row| {
                let header = row.ends_with(TABLE_HEADER);
                let row = row.trim_end_matches(TABLE_HEADER);
                let cells = row
                    .split(TABLE_CELL)
                    .filter(|cell| !cell.is_empty())
                    .map(without_link_widths)
                    .collect();
                (cells, header)
            })
            .collect();
        let mut widths: Vec<usize> = Vec::new();
        for (cells, _) in &rows {
            for (column, (cell, longer)) in cells.iter().enumerate() {
                if cell.contains(TABLE_SPAN) {
                    continue;
                }
                let length = (cell.chars().count() as isize + longer).max(0) as usize + 2;
                if widths.len() <= column {
                    widths.resize(column + 1, 3);
                }
                widths[column] = widths[column].max(length);
            }
        }
        let prefix = if quoted { "> " } else { "" };
        let mut lines: Vec<String> = Vec::new();
        let mut separated = false;
        for (index, (cells, header)) in rows.iter().enumerate() {
            let mut line = String::from("|");
            for (cell, _) in cells {
                let spans = cell.matches(TABLE_SPAN).count();
                line.push_str(&format!(" {} |", cell.replace(TABLE_SPAN, "")));
                line.push_str(&"|".repeat(spans));
            }
            lines.push(format!("{prefix}{line}"));
            if (*header || index == 0) && !separated {
                separated = true;
                let dashes: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
                lines.push(format!("{prefix}|{}|", dashes.join("|")));
            }
        }
        if let Some(caption) = caption {
            lines.push(format!("{prefix}[{caption}]"));
        }
        out.push_str(&lines.join("\n"));
    }
    out.push_str(rest);
    without_link_widths(&out).0
}

/// What follows a link in a table's cell: how much longer jdtls's own link
/// is than ours ([`Resolve::link_length`]), between [`LINK_WIDTH`]s, `p`
/// before a gain and `m` before a loss; nothing where they are as long.
pub(super) fn link_width(target: &str, resolve: &dyn Resolve) -> String {
    let Some((ours, theirs)) = resolve.link(target).zip(resolve.link_length(target)) else {
        return String::new();
    };
    let ours = ours.chars().count();
    match theirs.cmp(&ours) {
        std::cmp::Ordering::Equal => String::new(),
        std::cmp::Ordering::Greater => format!("{LINK_WIDTH}p{}{LINK_WIDTH}", theirs - ours),
        std::cmp::Ordering::Less => format!("{LINK_WIDTH}m{}{LINK_WIDTH}", ours - theirs),
    }
}

/// `text` without its [`link_width`] marks, and how much longer jdtls's
/// links in it are.
fn without_link_widths(text: &str) -> (String, isize) {
    if !text.contains(LINK_WIDTH) {
        return (text.to_owned(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut longer = 0;
    let mut parts = text.split(LINK_WIDTH);
    out.push_str(parts.next().unwrap_or_default());
    while let Some(mark) = parts.next() {
        let amount: isize = mark
            .get(1..)
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0);
        longer += if mark.starts_with('m') {
            -amount
        } else {
            amount
        };
        out.push_str(parts.next().unwrap_or_default());
    }
    (out, longer)
}

/// The mark around how much longer jdtls's link is ([`link_width`]).
pub(super) const LINK_WIDTH: char = '\u{e012}';
