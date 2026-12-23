package com.demo.ledger;

/** One entry that the book reads. */
public class Entry {
    private final Kind kind;
    private final Posting posting;
    private final String text;

    public Entry(Kind kind, Posting posting, String text) {
        this.kind = kind;
        this.posting = posting;
        this.text = text;
    }

    public Kind kind() {
        return kind;
    }

    public Posting posting() {
        return posting;
    }

    public String text() {
        return text;
    }

    public boolean isRemark() {
        return kind == Kind.REMARK;
    }

    public boolean isBlank() {
        return text.trim().isEmpty();
    }
}
