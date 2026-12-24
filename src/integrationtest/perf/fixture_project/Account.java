package com.demo.ledger;

import java.util.ArrayList;
import java.util.List;

/** A place that holds money. */
public class Account {
    private final String name;
    private final Account parent;
    private final List<Account> children = new ArrayList<>();
    private final List<Posting> postings = new ArrayList<>();
    private Money balance = Money.ZERO;
    private boolean open = true;

    public Account(String name) {
        this(name, null);
    }

    public Account(String name, Account parent) {
        this.name = name;
        this.parent = parent;
    }

    /** The name without its parents. */
    public String name() {
        return name;
    }

    /** The account that contains this one, or {@code null}. */
    public Account parent() {
        return parent;
    }

    public List<Account> children() {
        return children;
    }

    public List<Posting> postings() {
        return postings;
    }

    public Money balance() {
        return balance;
    }

    public boolean isOpen() {
        return open;
    }

    public boolean isNamed(String other) {
        return name.equals(other);
    }

    public boolean isNamed(String first, String second) {
        return isNamed(first) || isNamed(second);
    }

    /**
     * Adds a part to this account.
     *
     * @param child the new part
     * @return the new part
     */
    public Account add(Account child) {
        children.add(child);
        return child;
    }

    /**
     * Adds a posting and its amount to this account.
     *
     * @param posting the posting
     * @return this account
     */
    public Account add(Posting posting) {
        postings.add(posting);
        balance = balance.plus(posting.amount());
        return this;
    }

    public Account close() {
        open = false;
        return this;
    }
}
