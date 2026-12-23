package com.demo.ledger;

/** One line of an entry: a name, an amount and a note. */
public class Posting {
    private final String name;
    private Money amount;
    private String note = "";
    private boolean approved;

    public Posting(String name, Money amount) {
        this.name = name;
        this.amount = amount;
    }

    /** The name as it was written. */
    public String name() {
        return name;
    }

    /** The name in lower case, without spaces around it. */
    public String normalName() {
        return name.trim().toLowerCase();
    }

    /** The amount of money that moves. */
    public Money amount() {
        return amount;
    }

    public Posting amount(Money replacement) {
        amount = replacement;
        return this;
    }

    public String note() {
        return note;
    }

    public Posting note(String text) {
        note = text;
        return this;
    }

    public boolean hasNote() {
        return !note.isEmpty();
    }

    public boolean hasNote(String text) {
        return note.contains(text);
    }

    public boolean isApproved() {
        return approved;
    }

    public Posting approve() {
        approved = true;
        return this;
    }

    public Posting copy() {
        return new Posting(name, amount).note(note);
    }
}
